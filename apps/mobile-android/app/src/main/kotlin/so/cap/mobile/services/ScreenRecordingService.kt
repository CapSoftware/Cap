package so.cap.mobile.services

import android.Manifest
import android.app.Activity
import android.app.PendingIntent
import android.app.Service
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.PackageManager
import android.content.pm.ServiceInfo
import android.media.projection.MediaProjection
import android.media.projection.MediaProjectionConfig
import android.media.projection.MediaProjectionManager
import android.os.Build
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.provider.Settings
import androidx.activity.result.contract.ActivityResultContract
import androidx.core.content.ContextCompat
import androidx.core.content.IntentCompat
import java.time.LocalDateTime
import java.time.format.DateTimeFormatter
import java.time.format.FormatStyle
import java.util.concurrent.atomic.AtomicBoolean
import kotlin.time.Duration
import kotlin.time.Duration.Companion.ZERO
import kotlin.time.Duration.Companion.seconds
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.MainScope
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import so.cap.kit.CapInPictureLog
import so.cap.kit.PictureChoice
import so.cap.kit.RecordedSegment
import so.cap.kit.RecordingClock
import so.cap.kit.RecordingJob
import so.cap.kit.RecordingTrack
import so.cap.kit.RecordingUploads
import so.cap.media.CaptureClock
import so.cap.media.ScreenSize
import so.cap.media.Segment
import so.cap.media.SegmentFolder
import so.cap.media.SegmentTrack
import so.cap.media.SegmentWriter
import so.cap.media.SegmentWriterException
import so.cap.media.VideoEncoderCapabilities
import so.cap.media.VideoFormat
import so.cap.mobile.CapApplication
import so.cap.mobile.R
import so.cap.mobile.app.Notifications
import so.cap.mobile.app.capOnScreen
import so.cap.mobile.features.record.RecordingVideoFormats

/** What Android asks the person to share. Before Android 14 it is always the whole screen. */
enum class SharedScreen {
    WHOLE,
    ONE_APP;

    companion object {
        val canBeOneApp: Boolean
            get() = Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE
    }
}

class ScreenCaptureConsent : ActivityResultContract<SharedScreen, Intent?>() {
    override fun createIntent(context: Context, input: SharedScreen): Intent {
        val projection = context.getSystemService(MediaProjectionManager::class.java)
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.UPSIDE_DOWN_CAKE)
            return projection.createScreenCaptureIntent()
        return projection.createScreenCaptureIntent(
            when (input) {
                SharedScreen.WHOLE -> MediaProjectionConfig.createConfigForDefaultDisplay()
                SharedScreen.ONE_APP -> MediaProjectionConfig.createConfigForUserChoice()
            }
        )
    }

    override fun parseResult(resultCode: Int, intent: Intent?): Intent? = intent.takeIf {
        resultCode == Activity.RESULT_OK
    }
}

sealed interface ScreenRecordingState {
    data object Idle : ScreenRecordingState

    /** [floats] when the countdown stands over other apps, with its own Cancel. */
    data class Counting(val recordingAt: Long, val floats: Boolean = false) : ScreenRecordingState

    data class Recording(
        override val startedAt: Long,
        override val pausedAt: Long? = null,
        val limit: Duration? = null,
    ) : ScreenRecordingState, TimedRecordingState {
        override val paused: Boolean
            get() = pausedAt != null

        override fun elapsed(nowMillis: Long): Long = (pausedAt ?: nowMillis) - startedAt
    }

    data object Saving : ScreenRecordingState
}

class ScreenRecordingService : Service() {
    private class Prepared(
        val job: RecordingJob,
        val shipments: Shipments,
        val feed: LiveRecordingFeed,
        val pipeline: ScreenPipeline,
        var audio: ScreenAudio? = null,
    )

    // Encoders can hand over their track headers as soon as they start, which is before the
    // recording, and so before there is a job to add them to.
    private class Shipments(private val uploads: RecordingUploads, private val jobId: String) {
        private class Shipment(val segment: RecordedSegment, val showsCap: Boolean)

        private var held: MutableList<Shipment>? = mutableListOf()

        @Synchronized
        fun add(segment: RecordedSegment, showsCap: Boolean) {
            held?.add(Shipment(segment, showsCap)) ?: uploads.add(segment, jobId, showsCap)
        }

        @Synchronized
        fun begin() {
            held?.forEach { uploads.add(it.segment, jobId, it.showsCap) }
            held = null
        }
    }

    // The recording's own picture in its notice, which is made while it is still going.
    private inner class Illustration(private val jobId: String, private val cap: CapInPictureLog) {
        private val choice = PictureChoice()
        private var seconds = 0.0

        /** Whether [segment] begins with Cap itself. */
        fun add(segment: Segment): Boolean {
            if (segment.track != SegmentTrack.VIDEO) return false
            val file = services.recordingUploads.directory(jobId).resolve(segment.fileName)
            if (segment.isInitialization) {
                notifications.art.keepInitialization(jobId, file)
                return false
            }
            val showsCap = cap.showsCap(seconds)
            if (choice.takes(seconds, showsCap)) notifications.art.saveSegment(jobId, file)
            seconds += segment.duration
            return showsCap
        }
    }

    private class Recording(
        val job: RecordingJob,
        val pipeline: ScreenPipeline,
        val audio: ScreenAudio?,
        val stops: ScreenRecordingStops,
        val feed: LiveRecordingFeed,
    )

    private val services
        get() = (application as CapApplication).services

    private val main = Handler(Looper.getMainLooper())
    private val scope = MainScope()
    private val notifications
        get() = services.notifications

    private var startedAt = 0L
    private var projection: MediaProjection? = null
    private var handedToUpload = false
    private var recording: Recording? = null
    private var uploadFailure: String? = null
    private var writerFailure: SegmentWriterException.Reason? = null
    private var live: LiveRecording? = null
    private var clock = RecordingClock(0)
    private var bubble = false
    private var types = 0
    private var overlay: RecordingOverlay? = null
    private var preparing: Job? = null

    private val projectionStopped =
        object : MediaProjection.Callback() {
            override fun onStop() = stop(ScreenRecordingStop.SYSTEM)
        }

    private val screenOff =
        object : BroadcastReceiver() {
            override fun onReceive(context: Context, intent: Intent) =
                stop(ScreenRecordingStop.LOCKED)
        }

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        when (intent?.action) {
            ACTION_START -> start(intent)
            ACTION_STOP -> stop(ScreenRecordingStop.APP)
            ACTION_STOP_FROM_NOTIFICATION -> stop(ScreenRecordingStop.NOTIFICATION)
            ACTION_UPLOAD_FAILED -> uploadFailed(intent)
            ACTION_DISCARD -> discard()
            ACTION_CANCEL_COUNTDOWN -> cancelCountdown()
            ACTION_TOGGLE_PAUSE -> togglePause()
            ACTION_TOGGLE_MICROPHONE -> toggleMicrophone()
        }
        return START_NOT_STICKY
    }

    override fun onDestroy() {
        dismissOverlay()
        live?.let(LiveRecordings::drop)
        clearCountdownRequest()
        if (state.value is ScreenRecordingState.Counting) state.value = ScreenRecordingState.Idle
        releaseProjection()
        scope.cancel()
        super.onDestroy()
    }

    private fun start(intent: Intent) {
        if (preparing != null || projection != null || state.value != ScreenRecordingState.Idle) {
            return
        }
        val live = LiveRecordings.begin(RecordingKind.INSTANT)
        this.live = live
        uploadFailure = null
        writerFailure = null
        val seconds = intent.getIntExtra(EXTRA_COUNTDOWN, 0).seconds
        val recordingAt = System.currentTimeMillis() + seconds.inWholeMilliseconds
        val microphone =
            intent.getBooleanExtra(EXTRA_MICROPHONE, false) &&
                granted(Manifest.permission.RECORD_AUDIO)
        types = ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PROJECTION
        if (microphone && Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            types = types or ServiceInfo.FOREGROUND_SERVICE_TYPE_MICROPHONE
        }
        val countdownSeen = intent.getBooleanExtra(EXTRA_COUNTDOWN_SEEN, true)
        val counting = { seen: Boolean ->
            notifications.recordingCountdown(recordingAt, stopFromNotification(this), seen)
        }
        startForeground(
            NOTIFICATION_ID,
            if (seconds > ZERO) {
                counting(countdownSeen)
            } else {
                notifications.recording(recordingAt, withCamera = false, stopping = false)
            },
            types,
        )
        val countdown = RecordingCountdown(seconds)
        RecordingReadiness.obstacle(this, RecordingKind.INSTANT)?.let {
            return fail(it)
        }
        val userId = services.vault.credentials?.userId ?: return fail(RecordingBlocker.SIGNED_OUT)
        val projection = project(intent) ?: return fail(RecordingBlocker.CONSENT_LOST)
        if (countdown.counts) {
            live.recordingAt = recordingAt
            if (intent.getBooleanExtra(EXTRA_OVERLAY, false)) overlay = overlay(live)
            state.value = ScreenRecordingState.Counting(recordingAt, floats = overlay != null)
        }
        preparing = scope.launch {
            var prepared: Prepared? = null
            try {
                val opened =
                    opening(::abandon) { prepare(intent, projection, userId, live) }
                        .also { prepared = it }
                if (countdown.counts && !countdownSeen) {
                    delay(countdown.untilNoticeGoes())
                    notifications.post(NOTIFICATION_ID, counting(true))
                }
                delay(countdown.untilMicrophone())
                opened.audio =
                    startScreenAudio(
                        projection,
                        opened.pipeline.writer,
                        microphone,
                        granted(Manifest.permission.RECORD_AUDIO),
                        opened.feed,
                    )
                delay(countdown.untilOverlayClears())
                overlay?.clear()
                val readyNs = CaptureClock.nowNs()
                delay(countdown.left())
                prepared = null
                preparing = null
                begin(intent, opened, countdown.start(readyNs))
            } catch (_: SegmentWriterException) {
                preparing = null
                fail(RecordingBlocker.NO_ENCODER)
            } finally {
                prepared?.let(::abandon)
            }
        }
    }

    private fun granted(permission: String): Boolean =
        checkSelfPermission(permission) == PackageManager.PERMISSION_GRANTED

    private fun project(intent: Intent): MediaProjection? {
        val consent = IntentCompat.getParcelableExtra(intent, EXTRA_CONSENT, Intent::class.java)
        return try {
            consent
                ?.let {
                    getSystemService(MediaProjectionManager::class.java)
                        .getMediaProjection(Activity.RESULT_OK, it)
                }
                ?.also {
                    it.registerCallback(projectionStopped, main)
                    projection = it
                }
        } catch (_: SecurityException) {
            null
        }
    }

    private fun prepare(
        intent: Intent,
        projection: MediaProjection,
        userId: String,
        live: LiveRecording,
    ): Prepared {
        val display = ScreenSize.of(this)
        val format =
            screenRecordingFormat(
                display.width,
                display.height,
                intent.getIntExtra(EXTRA_QUALITY, 1080),
                intent.getIntExtra(EXTRA_FPS, 60),
                VideoEncoderCapabilities::capFrameRate,
            )
        val job =
            RecordingJob(
                userId = userId,
                title =
                    "Screen Recording " +
                        LocalDateTime.now()
                            .format(
                                DateTimeFormatter.ofLocalizedDateTime(
                                    FormatStyle.MEDIUM,
                                    FormatStyle.SHORT,
                                )
                            ),
                format = format,
                organizationId = null,
                folderId = intent.getStringExtra(EXTRA_FOLDER),
                hasAudio = true,
            )
        val uploads = services.recordingUploads
        val directory = uploads.directory(job.id)
        val bitrate = VideoFormat.screenBitrate(format.width, format.height, format.fps)
        val shipments = Shipments(uploads, job.id)
        val feed =
            LiveRecordingFeed(
                live,
                directory,
                RecordingReadiness.forecast(RecordingKind.INSTANT, bitrate),
                scope,
                onNoSpace = { stop(ScreenRecordingStop.NO_SPACE) },
            )
        val illustration = Illustration(job.id, feed.cap)
        try {
            val writer =
                SegmentWriter(
                    SegmentFolder(directory),
                    VideoFormat(format.width, format.height, format.fps, bitrate),
                    audio = true,
                    onSegment = {
                        feed.recorded(it)
                        shipments.add(it.recorded(), illustration.add(it))
                    },
                    onFailure = {
                        main.post {
                            writerFailure = it.reason
                            stop(ScreenRecordingStop.FAILED)
                        }
                    },
                    onStart = { main.post { firstFrame(it) } },
                )
            val pipeline =
                ScreenPipeline.open(
                    this,
                    projection,
                    ScreenSize(format.width, format.height),
                    format.fps,
                    writer,
                ) {
                    main.post { stop(ScreenRecordingStop.FAILED) }
                }
            return Prepared(job, shipments, feed, pipeline)
        } catch (error: SegmentWriterException) {
            uploads.discard(job.id)
            throw error
        }
    }

    private fun abandon(prepared: Prepared) {
        prepared.audio?.stop()
        prepared.feed.stop()
        prepared.pipeline.cancel { services.recordingUploads.discard(prepared.job.id) }
    }

    private fun begin(intent: Intent, prepared: Prepared, start: RecordingStart) {
        val live = prepared.feed.live
        val job = prepared.job
        prepared.pipeline.begin(start)
        clearCountdownRequest()
        val stops = ScreenRecordingStops(scope, ScreenRecordingStops.FREE_LIMIT, onStop = ::finish)
        recording = Recording(job, prepared.pipeline, prepared.audio, stops, prepared.feed)
        startedAt = System.currentTimeMillis() - (CaptureClock.nowNs() - start.atNs) / 1_000_000
        clock = RecordingClock(startedAt)
        live.limitMillis = stops.limit?.inWholeMilliseconds
        live.stage = RecordingStage.RECORDING
        microphoneOn.value = prepared.audio?.microphone?.on
        val withOverlay =
            intent.getBooleanExtra(EXTRA_OVERLAY, false) && Settings.canDrawOverlays(this)
        bubble =
            withOverlay &&
                intent.getBooleanExtra(EXTRA_CAMERA, false) &&
                granted(Manifest.permission.CAMERA)
        if (bubble && Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            types = types or ServiceInfo.FOREGROUND_SERVICE_TYPE_CAMERA
        }
        startForeground(
            NOTIFICATION_ID,
            notifications.recording(startedAt, withCamera = bubble, stopping = false),
            types,
        )
        state.value = ScreenRecordingState.Recording(startedAt, limit = stops.limit)
        val uploads = services.recordingUploads
        RecordingUploads.markActive(job.id, true)
        uploads.begin(job)
        prepared.shipments.begin()
        prepared.feed.watchSpace()
        prepared.feed.followCap((application as CapApplication).window.shows)
        prepared.feed.followUpload(uploads, job.id)
        ContextCompat.registerReceiver(
            this,
            screenOff,
            IntentFilter(Intent.ACTION_SCREEN_OFF),
            ContextCompat.RECEIVER_NOT_EXPORTED,
        )
        if (withOverlay) {
            overlay = overlay ?: overlay(live)
            overlay?.begin(withCamera = bubble)
        }
        scope.launch {
            val unlimited =
                screenRecordingIsUnlimited(services.api) {
                    services.recordingCoordinator.session?.plan
                }
            if (unlimited) {
                stops.lift()
                live.limitMillis = null
                state.update { (it as? ScreenRecordingState.Recording)?.copy(limit = null) ?: it }
            }
        }
    }

    private fun firstFrame(originUs: Long) {
        if (recording == null) return
        live?.started(originUs)
        clock.begin(System.currentTimeMillis() - (CaptureClock.nowUs() - originUs) / 1_000)
        startedAt = clock.startedAt
        state.update {
            (it as? ScreenRecordingState.Recording)?.copy(
                startedAt = clock.startedAt,
                pausedAt = clock.pausedAt,
            ) ?: it
        }
    }

    private fun togglePause() {
        val current = recording ?: return
        val now = System.currentTimeMillis()
        val nowUs = CaptureClock.nowUs()
        if (clock.isPaused) {
            clock.resume(now)
            current.pipeline.writer.resume(nowUs)
            live?.resumed(nowUs)
            current.stops.resume()
        } else {
            clock.pause(now)
            current.pipeline.writer.pause(nowUs)
            live?.paused(nowUs)
            current.stops.pause()
        }
        state.value =
            ScreenRecordingState.Recording(clock.startedAt, clock.pausedAt, current.stops.limit)
        notifications.post(
            NOTIFICATION_ID,
            notifications.recording(
                clock.startedAt,
                withCamera = bubble,
                stopping = false,
                paused = clock.isPaused,
                pausedAtMillis = clock.pausedAt,
            ),
        )
        overlay?.update()
    }

    private fun toggleMicrophone() {
        val control = recording?.audio?.microphone ?: return
        control.toggle()
        recording?.feed?.microphone(control.on)
        microphoneOn.value = control.on
        overlay?.update()
    }

    private fun filmBubble(on: Boolean): Boolean {
        if (recording == null) return false
        if (bubble == on) return true
        val next =
            when {
                Build.VERSION.SDK_INT < Build.VERSION_CODES.R -> types
                on -> types or ServiceInfo.FOREGROUND_SERVICE_TYPE_CAMERA
                else -> types and ServiceInfo.FOREGROUND_SERVICE_TYPE_CAMERA.inv()
            }
        try {
            startForeground(
                NOTIFICATION_ID,
                notifications.recording(
                    clock.startedAt,
                    withCamera = on,
                    stopping = false,
                    paused = clock.isPaused,
                    pausedAtMillis = clock.pausedAt,
                ),
                next,
            )
        } catch (_: SecurityException) {
            return false
        }
        types = next
        bubble = on
        return true
    }

    private fun overlay(live: LiveRecording): RecordingOverlay? =
        RecordingOverlay(
                this,
                services.capture,
                scope,
                live,
                mutedLevel = { recording?.audio?.microphone?.mutedLevel ?: 0f },
                onPauseToggle = ::togglePause,
                onStop = { stop(ScreenRecordingStop.OVERLAY) },
                onMicrophoneToggle = ::toggleMicrophone,
                onCamera = ::filmBubble,
            )
            .takeIf(RecordingOverlay::show)

    private fun dismissOverlay() {
        overlay?.dismiss()
        overlay = null
    }

    private fun uploadFailed(intent: Intent) {
        if (recording?.job?.id != intent.getStringExtra(EXTRA_JOB)) return
        uploadFailure = intent.getStringExtra(EXTRA_MESSAGE)
        stop(ScreenRecordingStop.FAILED)
    }

    private fun stop(reason: ScreenRecordingStop) {
        val current = recording
        when {
            current != null -> current.stops.stop(reason)
            preparing == null -> if (state.value == ScreenRecordingState.Idle) stopSelf()
            reason == ScreenRecordingStop.FAILED -> fail(RecordingBlocker.NO_ENCODER)
            reason == ScreenRecordingStop.SYSTEM -> fail(RecordingBlocker.CONSENT_LOST)
            else -> cancelCountdown()
        }
    }

    private fun cancelCountdown() {
        clearCountdownRequest()
        if (preparing == null) {
            if (recording == null && projection == null) stopSelf()
            return
        }
        live?.let(LiveRecordings::drop)
        end()
    }

    private fun discard() {
        val current = recording ?: return stop(ScreenRecordingStop.APP)
        recording = null
        dismissOverlay()
        current.stops.lift()
        current.feed.stop()
        live?.let(LiveRecordings::drop)
        unregisterReceiver(screenOff)
        current.audio?.stop()
        current.pipeline.cancel {
            main.post {
                RecordingUploads.markActive(current.job.id, false)
                end()
            }
        }
        releaseProjection()
    }

    private fun finish(reason: ScreenRecordingStop) {
        val current = recording ?: return
        recording = null
        dismissOverlay()
        state.value = ScreenRecordingState.Saving
        live?.stage = RecordingStage.SAVING
        current.feed.saving()
        unregisterReceiver(screenOff)
        notifications.post(
            NOTIFICATION_ID,
            notifications.recording(clock.startedAt, withCamera = bubble, stopping = true),
        )
        val stopUs = CaptureClock.nowUs()
        scope.launch(start = CoroutineStart.UNDISPATCHED) {
            launch(Dispatchers.Default) { current.audio?.stop() }
            conclude(current, reason, current.pipeline.finish(stopUs))
        }
        releaseProjection()
    }

    private suspend fun conclude(
        current: Recording,
        reason: ScreenRecordingStop,
        result: Result<Double>,
    ) {
        val job = current.job
        val uploads = services.recordingUploads
        val duration = result.getOrElse { uploads.job(job.id)?.recordedDuration ?: 0.0 }
        val unfinished =
            (result.exceptionOrNull() as? SegmentWriterException)?.reason ==
                SegmentWriterException.Reason.UNFINISHED
        val end =
            withContext(Dispatchers.IO) {
                (if (unfinished) RecordingEnd.WRITE_FAILED else reason.end(writerFailure))
                    .explained { RecordingReadiness.spaceLeft(this@ScreenRecordingService, KIND) }
            }
        val kept = concludeScreenRecording(uploads, services.api, job.id, duration, end.cut)
        val finished = uploads.job(job.id)
        if (kept) services.recordingCoordinator.screenRecordingStopped(job.id)
        current.feed.stop()
        LiveRecordings.end(current.feed.live, end, kept)
        val failure = uploadFailure ?: finished?.failure
        handedToUpload = kept && failure == null
        if (failure != null) {
            notifications.post(SAVED_NOTIFICATION_ID, notifications.recordingFailed(failure))
        } else if (kept) {
            services.captureCards.recording(job.id, duration, cutShort = end.cut != null) {
                services.recordingCoordinator.copied(job.id)
            }
        } else if (
            capOnScreen() &&
                (reason == ScreenRecordingStop.APP || reason == ScreenRecordingStop.NOTIFICATION)
        ) {
            services.recordingCoordinator.screenRecordingTooShort()
        } else if (
            reason == ScreenRecordingStop.OVERLAY || reason == ScreenRecordingStop.NOTIFICATION
        ) {
            notifications.post(
                SAVED_NOTIFICATION_ID,
                notifications.recordingFailed(getString(R.string.screen_recording_too_short)),
            )
        } else if (reason == ScreenRecordingStop.FAILED) {
            notifications.post(
                SAVED_NOTIFICATION_ID,
                notifications.recordingFailed(getString(R.string.screen_recording_start_failed)),
            )
        }
        end()
    }

    private fun fail(blocker: RecordingBlocker) {
        live?.let { LiveRecordings.refuse(it, blocker) }
        notifications.post(
            SAVED_NOTIFICATION_ID,
            notifications.recordingFailed(getString(blocker.message)),
        )
        end()
    }

    private fun releaseProjection() {
        projection?.let {
            it.unregisterCallback(projectionStopped)
            it.stop()
        }
        projection = null
    }

    private fun end() {
        dismissOverlay()
        preparing?.cancel()
        preparing = null
        releaseProjection()
        state.value = ScreenRecordingState.Idle
        microphoneOn.value = null
        stopForeground(if (handedToUpload) STOP_FOREGROUND_DETACH else STOP_FOREGROUND_REMOVE)
        handedToUpload = false
        stopSelf()
    }

    companion object {
        val microphoneOn = MutableStateFlow<Boolean?>(null)

        private val KIND = RecordingKind.INSTANT
        private const val ACTION_TOGGLE_PAUSE = "so.cap.mobile.screen-recording.toggle-pause"
        private const val ACTION_TOGGLE_MICROPHONE =
            "so.cap.mobile.screen-recording.toggle-microphone"
        private const val ACTION_START = "so.cap.mobile.screen-recording.start"
        private const val ACTION_STOP = "so.cap.mobile.screen-recording.stop"
        private const val ACTION_STOP_FROM_NOTIFICATION =
            "so.cap.mobile.screen-recording.stop-from-notification"
        private const val EXTRA_CONSENT = "consent"
        private const val EXTRA_MICROPHONE = "microphone"
        private const val EXTRA_CAMERA = "camera"
        private const val EXTRA_OVERLAY = "overlay"
        private const val EXTRA_QUALITY = "quality"
        private const val EXTRA_FPS = "fps"
        private const val ACTION_UPLOAD_FAILED = "so.cap.mobile.screen-recording.upload-failed"
        private const val ACTION_DISCARD = "so.cap.mobile.screen-recording.discard"
        private const val ACTION_CANCEL_COUNTDOWN =
            "so.cap.mobile.screen-recording.cancel-countdown"
        private const val EXTRA_COUNTDOWN = "countdown"
        private const val EXTRA_COUNTDOWN_SEEN = "countdown-seen"
        private const val EXTRA_FOLDER = "folder"
        private const val EXTRA_JOB = "job"
        private const val EXTRA_MESSAGE = "message"
        private const val NOTIFICATION_ID = Notifications.CAPTURE
        private const val SAVED_NOTIFICATION_ID = 4

        private val state = MutableStateFlow<ScreenRecordingState>(ScreenRecordingState.Idle)
        val current: StateFlow<ScreenRecordingState> = state.asStateFlow()
        private val countdownRequested = AtomicBoolean(false)

        fun isCapturing(): Boolean =
            state.value is ScreenRecordingState.Counting ||
                state.value is ScreenRecordingState.Recording

        fun start(
            context: Context,
            consent: Intent,
            microphone: Boolean,
            camera: Boolean,
            overlay: Boolean,
            folderId: String?,
            quality: Int,
            framesPerSecond: Int,
            countdownSeconds: Int,
            countdownSeen: Boolean = true,
        ) {
            if (countdownSeconds > 0) countdownRequested.set(true)
            context.startForegroundService(
                Intent(context, ScreenRecordingService::class.java)
                    .setAction(ACTION_START)
                    .putExtra(EXTRA_CONSENT, consent)
                    .putExtra(EXTRA_MICROPHONE, microphone)
                    .putExtra(EXTRA_CAMERA, camera)
                    .putExtra(EXTRA_OVERLAY, overlay)
                    .putExtra(EXTRA_FOLDER, folderId)
                    .putExtra(EXTRA_QUALITY, quality)
                    .putExtra(EXTRA_FPS, framesPerSecond)
                    .putExtra(EXTRA_COUNTDOWN, countdownSeconds)
                    .putExtra(EXTRA_COUNTDOWN_SEEN, countdownSeen)
            )
        }

        fun cancelCountdown(context: Context) {
            if (!countdownRequested.getAndSet(false)) return
            context.startService(
                Intent(context, ScreenRecordingService::class.java)
                    .setAction(ACTION_CANCEL_COUNTDOWN)
            )
        }

        private fun clearCountdownRequest() {
            countdownRequested.set(false)
        }

        fun togglePause(context: Context) {
            if (state.value !is ScreenRecordingState.Recording) return
            context.startService(
                Intent(context, ScreenRecordingService::class.java).setAction(ACTION_TOGGLE_PAUSE)
            )
        }

        fun toggleMicrophone(context: Context) {
            if (state.value !is ScreenRecordingState.Recording) return
            context.startService(
                Intent(context, ScreenRecordingService::class.java)
                    .setAction(ACTION_TOGGLE_MICROPHONE)
            )
        }

        private fun idle(): Boolean =
            state.value == ScreenRecordingState.Idle &&
                LiveRecordings.current.value?.kind != RecordingKind.INSTANT

        fun stop(context: Context) {
            if (idle()) return
            context.startService(
                Intent(context, ScreenRecordingService::class.java).setAction(ACTION_STOP)
            )
        }

        suspend fun discard(context: Context) {
            if (idle()) return
            context.startService(
                Intent(context, ScreenRecordingService::class.java).setAction(ACTION_DISCARD)
            )
            LiveRecordings.current.first { it?.kind != RecordingKind.INSTANT }
            state.first { it == ScreenRecordingState.Idle }
        }

        fun togglePauseFromNotification(context: Context): PendingIntent =
            PendingIntent.getService(
                context,
                1,
                Intent(context, ScreenRecordingService::class.java).setAction(ACTION_TOGGLE_PAUSE),
                PendingIntent.FLAG_IMMUTABLE,
            )

        fun stopFromNotification(context: Context): PendingIntent =
            PendingIntent.getService(
                context,
                0,
                Intent(context, ScreenRecordingService::class.java)
                    .setAction(ACTION_STOP_FROM_NOTIFICATION),
                PendingIntent.FLAG_IMMUTABLE,
            )

        fun uploadFailed(context: Context, jobId: String, message: String) {
            if (state.value == ScreenRecordingState.Idle) return
            context.startService(
                Intent(context, ScreenRecordingService::class.java)
                    .setAction(ACTION_UPLOAD_FAILED)
                    .putExtra(EXTRA_JOB, jobId)
                    .putExtra(EXTRA_MESSAGE, message)
            )
        }
    }
}

internal fun screenRecordingFormat(
    displayWidth: Int,
    displayHeight: Int,
    quality: Int,
    framesPerSecond: Int,
    capFrameRate: (Int, Int, Int) -> Int?,
) =
    RecordingVideoFormats.screen(
        displayWidth,
        displayHeight,
        quality,
        framesPerSecond,
        capFrameRate,
    )

private fun Segment.recorded() =
    RecordedSegment(
        when (track) {
            SegmentTrack.VIDEO -> RecordingTrack.VIDEO
            SegmentTrack.AUDIO -> RecordingTrack.AUDIO
        },
        index,
        duration,
        bytes,
    )
