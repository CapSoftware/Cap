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
import so.cap.kit.RecordedSegment
import so.cap.kit.RecordingClock
import so.cap.kit.RecordingJob
import so.cap.kit.RecordingTrack
import so.cap.kit.RecordingUploads
import so.cap.media.CaptureClock
import so.cap.media.ScreenCapture
import so.cap.media.ScreenSize
import so.cap.media.Segment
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

class ScreenCaptureConsent : ActivityResultContract<Unit, Intent?>() {
    override fun createIntent(context: Context, input: Unit): Intent =
        context.getSystemService(MediaProjectionManager::class.java).createScreenCaptureIntent()

    override fun parseResult(resultCode: Int, intent: Intent?): Intent? = intent.takeIf {
        resultCode == Activity.RESULT_OK
    }
}

sealed interface ScreenRecordingState {
    data object Idle : ScreenRecordingState

    data class Counting(val recordingAt: Long) : ScreenRecordingState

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
    private class Recording(
        val job: RecordingJob,
        val writer: SegmentWriter,
        val capture: ScreenCapture,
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
    private var failedStarts = 0
    private var handedToUpload = false
    private var recording: Recording? = null
    private var uploadFailure: String? = null
    private var writerFailure: SegmentWriterException.Reason? = null
    private var live: LiveRecording? = null
    private var clock = RecordingClock(0)
    private var bubble = false
    private var types = 0
    private var overlay: RecordingOverlay? = null
    private var countdown: Job? = null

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
        scope.cancel()
        super.onDestroy()
    }

    private fun start(intent: Intent) {
        if (projection != null || state.value != ScreenRecordingState.Idle) return
        val live = LiveRecordings.begin(RecordingKind.INSTANT)
        this.live = live
        val countdownSeconds = intent.getIntExtra(EXTRA_COUNTDOWN, 0)
        if (countdownSeconds <= 0) {
            begin(intent)
            return
        }
        val microphone =
            intent.getBooleanExtra(EXTRA_MICROPHONE, false) &&
                checkSelfPermission(Manifest.permission.RECORD_AUDIO) ==
                    PackageManager.PERMISSION_GRANTED
        val types =
            if (microphone && Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PROJECTION or
                    ServiceInfo.FOREGROUND_SERVICE_TYPE_MICROPHONE
            } else {
                ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PROJECTION
            }
        val countdownMillis = countdownSeconds * 1000L
        val recordingAt = System.currentTimeMillis() + countdownMillis
        startForeground(
            NOTIFICATION_ID,
            notifications.recordingCountdown(recordingAt, stopFromNotification(this)),
            types,
        )
        RecordingReadiness.obstacle(this, RecordingKind.INSTANT)?.let {
            return fail(it)
        }
        live.recordingAt = recordingAt
        state.value = ScreenRecordingState.Counting(recordingAt)
        countdown = scope.launch {
            delay(countdownMillis)
            if (state.value !is ScreenRecordingState.Counting) return@launch
            countdown = null
            clearCountdownRequest()
            begin(intent)
        }
    }

    private fun begin(intent: Intent) {
        if (projection != null) return
        val consent = IntentCompat.getParcelableExtra(intent, EXTRA_CONSENT, Intent::class.java)
        val audioGranted =
            checkSelfPermission(Manifest.permission.RECORD_AUDIO) ==
                PackageManager.PERMISSION_GRANTED
        val microphone = intent.getBooleanExtra(EXTRA_MICROPHONE, false) && audioGranted
        val withOverlay =
            intent.getBooleanExtra(EXTRA_OVERLAY, false) && Settings.canDrawOverlays(this)
        bubble =
            withOverlay &&
                intent.getBooleanExtra(EXTRA_CAMERA, false) &&
                checkSelfPermission(Manifest.permission.CAMERA) == PackageManager.PERMISSION_GRANTED
        val live = live ?: return
        uploadFailure = null
        writerFailure = null
        startedAt = System.currentTimeMillis()
        clock = RecordingClock(startedAt)
        types = ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PROJECTION
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            if (microphone) types = types or ServiceInfo.FOREGROUND_SERVICE_TYPE_MICROPHONE
            if (bubble) types = types or ServiceInfo.FOREGROUND_SERVICE_TYPE_CAMERA
        }
        startForeground(
            NOTIFICATION_ID,
            notifications.recording(startedAt, withCamera = bubble, stopping = false),
            types,
        )
        RecordingReadiness.obstacle(this, RecordingKind.INSTANT)?.let {
            return fail(it)
        }
        val started =
            try {
                consent?.let {
                    getSystemService(MediaProjectionManager::class.java)
                        .getMediaProjection(Activity.RESULT_OK, it)
                }
            } catch (_: SecurityException) {
                null
            } ?: return fail(RecordingBlocker.CONSENT_LOST)
        started.registerCallback(projectionStopped, main)
        projection = started
        val userId = services.vault.credentials?.userId ?: return fail(RecordingBlocker.SIGNED_OUT)
        val quality = intent.getIntExtra(EXTRA_QUALITY, 1080)
        val framesPerSecond = intent.getIntExtra(EXTRA_FPS, 60)
        val display = ScreenSize.of(this)
        val format =
            screenRecordingFormat(
                display.width,
                display.height,
                quality,
                framesPerSecond,
                VideoEncoderCapabilities::capFrameRate,
            )
        val size = ScreenSize(format.width, format.height)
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
        val bitrate = VideoFormat.screenBitrate(format.width, format.height)
        val feed =
            LiveRecordingFeed(
                live,
                uploads.directory(job.id),
                RecordingReadiness.forecast(RecordingKind.INSTANT, bitrate),
                scope,
                onNoSpace = { stop(ScreenRecordingStop.NO_SPACE) },
            )
        val writer =
            try {
                SegmentWriter(
                    uploads.directory(job.id),
                    VideoFormat(format.width, format.height, format.fps, bitrate),
                    audio = true,
                    onSegment = {
                        illustrate(it, job.id)
                        feed.recorded(it)
                        uploads.add(it.recorded(), job.id)
                    },
                    onFailure = {
                        main.post {
                            writerFailure = it.reason
                            stop(ScreenRecordingStop.FAILED)
                        }
                    },
                    onStart = { main.post { firstFrame(it) } },
                )
            } catch (_: SegmentWriterException) {
                uploads.discard(job.id)
                return fail(RecordingBlocker.NO_ENCODER)
            }
        RecordingUploads.markActive(job.id, true)
        uploads.begin(job)
        val capture =
            try {
                ScreenCapture(
                    started,
                    size,
                    resources.configuration.densityDpi,
                    format.fps,
                    writer.inputSurface,
                ) {
                    main.post { stop(ScreenRecordingStop.FAILED) }
                }
            } catch (_: IllegalStateException) {
                writer.cancel {
                    main.post {
                        releaseProjection()
                        state.value = ScreenRecordingState.Idle
                        microphoneOn.value = null
                        LiveRecordings.refuse(live, RecordingBlocker.NO_ENCODER)
                        stopForeground(STOP_FOREGROUND_REMOVE)
                        notifications.post(
                            SAVED_NOTIFICATION_ID,
                            notifications.recordingFailed(
                                getString(R.string.screen_recording_start_failed)
                            ),
                        )
                        failedStarts++
                        scope.launch {
                            try {
                                concludeScreenRecording(uploads, services.api, job.id, 0.0)
                            } finally {
                                failedStarts--
                                if (
                                    projection == null && state.value == ScreenRecordingState.Idle
                                ) {
                                    stopWhenDone()
                                }
                            }
                        }
                    }
                }
                return
            }
        val stops = ScreenRecordingStops(scope, ScreenRecordingStops.FREE_LIMIT, onStop = ::finish)
        val audio = startScreenAudio(started, writer, microphone, audioGranted, feed)
        microphoneOn.value = audio?.microphone?.on
        recording = Recording(job, writer, capture, audio, stops, feed)
        feed.watchSpace()
        feed.followUpload(uploads, job.id)
        live.limitMillis = stops.limit?.inWholeMilliseconds
        live.stage = RecordingStage.RECORDING
        ContextCompat.registerReceiver(
            this,
            screenOff,
            IntentFilter(Intent.ACTION_SCREEN_OFF),
            ContextCompat.RECEIVER_NOT_EXPORTED,
        )
        state.value = ScreenRecordingState.Recording(startedAt, limit = stops.limit)
        if (withOverlay) {
            overlay =
                RecordingOverlay(
                        this,
                        services.capture,
                        scope,
                        live,
                        mutedLevel = { audio?.microphone?.mutedLevel ?: 0f },
                        onPauseToggle = ::togglePause,
                        onStop = { stop(ScreenRecordingStop.OVERLAY) },
                        onMicrophoneToggle = ::toggleMicrophone,
                        onCamera = ::filmBubble,
                    )
                    .takeIf { it.show(withCamera = bubble) }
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

    private fun illustrate(segment: Segment, jobId: String) {
        if (segment.track != SegmentTrack.VIDEO) return
        val file = services.recordingUploads.directory(jobId).resolve(segment.fileName)
        if (segment.isInitialization) {
            notifications.art.keepInitialization(jobId, file)
        } else if (segment.index in PICTURED_SEGMENTS) {
            notifications.art.saveSegment(jobId, file)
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
            current.writer.resume(nowUs)
            live?.resumed(nowUs)
            current.stops.resume()
        } else {
            clock.pause(now)
            current.writer.pause(nowUs)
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
        if (state.value is ScreenRecordingState.Counting) {
            cancelCountdown()
            return
        }
        val current = recording
        if (current != null) {
            current.stops.stop(reason)
        } else if (state.value == ScreenRecordingState.Idle) {
            stopWhenDone()
        }
    }

    private fun cancelCountdown() {
        clearCountdownRequest()
        countdown?.cancel()
        countdown = null
        if (state.value !is ScreenRecordingState.Counting) {
            if (recording == null && projection == null) stopSelf()
            return
        }
        state.value = ScreenRecordingState.Idle
        live?.let(LiveRecordings::drop)
        microphoneOn.value = null
        stopForeground(STOP_FOREGROUND_REMOVE)
        stopSelf()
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
        current.capture.stop {
            current.writer.cancel {
                main.post {
                    RecordingUploads.markActive(current.job.id, false)
                    end()
                }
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
        unregisterReceiver(screenOff)
        notifications.post(
            NOTIFICATION_ID,
            notifications.recording(clock.startedAt, withCamera = bubble, stopping = true),
        )
        current.audio?.stop()
        val stopUs = CaptureClock.nowUs()
        current.capture.stop {
            current.writer.finish(stopUs) { result ->
                main.post { conclude(current, reason, result) }
            }
        }
        releaseProjection()
    }

    private fun conclude(
        current: Recording,
        reason: ScreenRecordingStop,
        result: Result<Double>,
    ) {
        val job = current.job
        val uploads = services.recordingUploads
        val duration = result.getOrElse { uploads.job(job.id)?.recordedDuration ?: 0.0 }
        scope.launch {
            val kept = concludeScreenRecording(uploads, services.api, job.id, duration)
            val finished = uploads.job(job.id)
            if (kept) services.recordingCoordinator.screenRecordingStopped(job.id)
            current.feed.stop()
            LiveRecordings.end(current.feed.live, reason.end(writerFailure), kept)
            val failure = uploadFailure ?: finished?.failure
            handedToUpload = kept && failure == null
            if (failure != null) {
                notifications.post(SAVED_NOTIFICATION_ID, notifications.recordingFailed(failure))
            } else if (kept) {
                val unfinished =
                    (result.exceptionOrNull() as? SegmentWriterException)?.reason ==
                        SegmentWriterException.Reason.UNFINISHED
                saved(finished, reason, duration.takeIf { unfinished })
            } else if (
                capOnScreen() &&
                    (reason == ScreenRecordingStop.APP ||
                        reason == ScreenRecordingStop.NOTIFICATION)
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
                    notifications.recordingFailed(
                        getString(R.string.screen_recording_start_failed)
                    ),
                )
            }
            end()
        }
    }

    private fun saved(job: RecordingJob?, reason: ScreenRecordingStop, unfinished: Double?) {
        if (unfinished != null) {
            val text = getString(R.string.screen_recording_unfinished, unfinished.toInt())
            notifications.post(
                SAVED_NOTIFICATION_ID,
                notifications.recordingSaved(job?.capId, text),
            )
            return
        }
        val text =
            getString(
                when (reason) {
                    ScreenRecordingStop.LIMIT -> R.string.screen_recording_limit
                    ScreenRecordingStop.NO_SPACE -> R.string.recording_ended_space_saved
                    ScreenRecordingStop.FAILED -> R.string.screen_recording_write_failed
                    else -> return
                }
            )
        notifications.post(SAVED_NOTIFICATION_ID, notifications.recordingSaved(job?.capId, text))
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
        releaseProjection()
        state.value = ScreenRecordingState.Idle
        microphoneOn.value = null
        stopForeground(if (handedToUpload) STOP_FOREGROUND_DETACH else STOP_FOREGROUND_REMOVE)
        handedToUpload = false
        stopWhenDone()
    }

    private fun stopWhenDone() {
        if (failedStarts == 0) stopSelf()
    }

    companion object {
        val microphoneOn = MutableStateFlow<Boolean?>(null)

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
        private const val EXTRA_FOLDER = "folder"
        private const val EXTRA_JOB = "job"
        private const val EXTRA_MESSAGE = "message"
        private const val NOTIFICATION_ID = Notifications.CAPTURE
        private const val SAVED_NOTIFICATION_ID = 4
        private val PICTURED_SEGMENTS = listOf(1, 3)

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

        fun stop(context: Context) {
            if (state.value == ScreenRecordingState.Idle) return
            context.startService(
                Intent(context, ScreenRecordingService::class.java).setAction(ACTION_STOP)
            )
        }

        suspend fun discard(context: Context) {
            if (state.value == ScreenRecordingState.Idle) return
            context.startService(
                Intent(context, ScreenRecordingService::class.java).setAction(ACTION_DISCARD)
            )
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
