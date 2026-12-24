package so.cap.mobile.services

import android.Manifest
import android.app.Activity
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.PackageManager
import android.content.pm.ServiceInfo
import android.content.res.Configuration
import android.hardware.display.DisplayManager
import android.media.projection.MediaProjection
import android.media.projection.MediaProjectionManager
import android.os.Build
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.util.Size
import android.view.Display
import androidx.core.content.ContextCompat
import androidx.core.content.IntentCompat
import java.io.File
import java.io.IOException
import java.time.LocalDateTime
import java.time.format.DateTimeFormatter
import java.time.format.FormatStyle
import java.util.concurrent.atomic.AtomicBoolean
import kotlin.time.Duration.Companion.ZERO
import kotlin.time.Duration.Companion.seconds
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.MainScope
import kotlinx.coroutines.async
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull
import so.cap.kit.OverlayBounds
import so.cap.kit.PictureArea
import so.cap.kit.RecordingClock
import so.cap.kit.RecordingCut
import so.cap.kit.StudioProject
import so.cap.kit.StudioRecording
import so.cap.kit.StudioTrack
import so.cap.media.CameraCapture
import so.cap.media.CaptureClock
import so.cap.media.GlFrameRenderer
import so.cap.media.ScreenSize
import so.cap.media.SegmentWriter
import so.cap.media.SegmentWriterException
import so.cap.media.VideoEncoderCapabilities
import so.cap.media.VideoFormat
import so.cap.mobile.CapApplication
import so.cap.mobile.R
import so.cap.mobile.app.StudioProjects
import so.cap.mobile.app.capOnScreen
import so.cap.mobile.features.record.RecordingVideoFormats
import so.cap.mobile.features.studio.OpeningPicture
import so.cap.mobile.features.studio.StudioAhead

sealed interface StudioRecordingState {
    data object Idle : StudioRecordingState

    /** [floats] when the countdown stands over other apps, with its own Cancel. */
    data class Counting(val recordingAt: Long, val floats: Boolean = false) : StudioRecordingState

    data class Recording(override val startedAt: Long, override val pausedAt: Long? = null) :
        StudioRecordingState, TimedRecordingState {
        override val paused: Boolean
            get() = pausedAt != null

        override fun elapsed(nowMillis: Long): Long = (pausedAt ?: nowMillis) - startedAt
    }

    data object Saving : StudioRecordingState

    /** [ending] says why the recording stopped when nobody stopped it. */
    data class Saved(val projectId: String, val ending: String? = null) : StudioRecordingState
}

class StudioRecordingService : Service() {
    private class CameraTrack(
        private val renderer: GlFrameRenderer,
        private val capture: CameraCapture,
        val writer: SegmentWriter,
        val width: Int,
        val height: Int,
    ) {
        fun begin(start: RecordingStart) = renderer.begin(start.atNs)

        suspend fun finish(stopUs: Long): Result<Double> {
            val finished = CompletableDeferred<Result<Double>>()
            capture.close()
            renderer.stopEncoding { writer.finish(stopUs, finished::complete) }
            return finished.await().also { renderer.release() }
        }

        fun cancel() {
            capture.close()
            renderer.stopEncoding { writer.cancel(renderer::release) }
        }
    }

    private class Prepared(
        val id: String,
        val size: ScreenSize,
        val feed: LiveRecordingFeed,
        val pipeline: ScreenPipeline,
        val camera: CameraTrack?,
        var audio: ScreenAudio? = null,
    )

    private class Recording(
        val id: String,
        val title: String,
        val size: ScreenSize,
        val pipeline: ScreenPipeline,
        val audio: ScreenAudio?,
        val camera: CameraTrack?,
        val stops: ScreenRecordingStops,
        val statusBar: AppStatusBar,
        val feed: LiveRecordingFeed,
        var insets: List<MeasuredInsets>,
        var pauses: List<CapturePause> = emptyList(),
    )

    private val services
        get() = (application as CapApplication).services

    private val writers: StudioWriterFactory
        get() = application as? StudioWriterFactory ?: StudioWriterFactory.Default

    private val projects: StudioProjects
        get() = services.studioProjects

    private val main = Handler(Looper.getMainLooper())
    private val scope = MainScope()
    private var startedAt = 0L
    private var projection: MediaProjection? = null
    private var recording: Recording? = null
    private var live: String? = null
    private var clock = RecordingClock(0)
    private var overlay: RecordingOverlay? = null
    private var preparing: Job? = null
    private var status: LiveRecording? = null
    private var writerFailure: SegmentWriterException.Reason? = null

    private val projectionStopped =
        object : MediaProjection.Callback() {
            override fun onStop() = stop(ScreenRecordingStop.SYSTEM)
        }

    private val screenOff =
        object : BroadcastReceiver() {
            override fun onReceive(context: Context, intent: Intent) =
                stop(ScreenRecordingStop.LOCKED)
        }

    private val rotations =
        object : DisplayManager.DisplayListener {
            override fun onDisplayAdded(displayId: Int) = Unit

            override fun onDisplayRemoved(displayId: Int) = Unit

            override fun onDisplayChanged(displayId: Int) {
                if (displayId == Display.DEFAULT_DISPLAY) remeasure()
            }
        }

    override fun onConfigurationChanged(newConfig: Configuration) {
        super.onConfigurationChanged(newConfig)
        remeasure()
    }

    private fun remeasure() {
        val current = recording ?: return
        val next = measureInsets(current.statusBar) ?: return
        current.insets = ScreenInsetsProbe.recording(current.insets, next)
        saveProgress()
    }

    private fun measureInsets(statusBar: AppStatusBar): MeasuredInsets? {
        val display =
            getSystemService(DisplayManager::class.java).getDisplay(Display.DEFAULT_DISPLAY)
                ?: return null
        val insets = ScreenInsetsProbe.measure(this, statusBar) ?: return null
        return MeasuredInsets(CaptureClock.nowUs(), ScreenInsetsProbe.displayState(display), insets)
    }

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        when (intent?.action) {
            ACTION_START -> start(intent)
            ACTION_STOP -> stop(ScreenRecordingStop.APP)
            ACTION_STOP_FROM_NOTIFICATION -> stop(ScreenRecordingStop.NOTIFICATION)
            ACTION_DISCARD -> discard()
            ACTION_CANCEL_COUNTDOWN -> cancelCountdown()
            ACTION_TOGGLE_PAUSE -> togglePause()
            ACTION_TOGGLE_MICROPHONE -> toggleMicrophone()
        }
        return START_NOT_STICKY
    }

    override fun onDestroy() {
        dismissOverlay()
        status?.let(LiveRecordings::drop)
        clearCountdownRequest()
        if (state.value is StudioRecordingState.Counting) state.value = StudioRecordingState.Idle
        live?.let(StudioAssembly::recorded)
        releaseProjection()
        scope.cancel()
        super.onDestroy()
    }

    private fun busy(): Boolean =
        state.value is StudioRecordingState.Counting || state.value == StudioRecordingState.Saving

    private fun granted(permission: String): Boolean =
        checkSelfPermission(permission) == PackageManager.PERMISSION_GRANTED

    private fun start(intent: Intent) {
        if (preparing != null || projection != null || recording != null || busy()) return
        val status = LiveRecordings.begin(RecordingKind.STUDIO)
        this.status = status
        writerFailure = null
        val seconds = intent.getIntExtra(EXTRA_COUNTDOWN, 0).seconds
        val recordingAt = System.currentTimeMillis() + seconds.inWholeMilliseconds
        val microphone =
            intent.getBooleanExtra(EXTRA_MICROPHONE, false) &&
                granted(Manifest.permission.RECORD_AUDIO)
        val withCamera =
            intent.getBooleanExtra(EXTRA_CAMERA, false) && granted(Manifest.permission.CAMERA)
        var types = ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PROJECTION
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            if (microphone) types = types or ServiceInfo.FOREGROUND_SERVICE_TYPE_MICROPHONE
            if (withCamera) types = types or ServiceInfo.FOREGROUND_SERVICE_TYPE_CAMERA
        }
        val countdownSeen = intent.getBooleanExtra(EXTRA_COUNTDOWN_SEEN, true)
        val counting = { seen: Boolean ->
            services.notifications.recordingCountdown(recordingAt, stopFromNotification(this), seen)
        }
        startForeground(
            NOTIFICATION_ID,
            if (seconds > ZERO) {
                counting(countdownSeen)
            } else {
                recordingNotification(recordingAt, withCamera)
            },
            types,
        )
        val countdown = RecordingCountdown(seconds)
        RecordingReadiness.obstacle(this, RecordingKind.STUDIO)?.let {
            return fail(it)
        }
        val projection = project(intent) ?: return fail(RecordingBlocker.CONSENT_LOST)
        if (countdown.counts) {
            status.recordingAt = recordingAt
            if (intent.getBooleanExtra(EXTRA_OVERLAY, false)) overlay = overlay(status)
            state.value = StudioRecordingState.Counting(recordingAt, floats = overlay != null)
        }
        preparing = scope.launch {
            var prepared: Prepared? = null
            try {
                val opened =
                    opening(::abandon) { prepare(intent, projection, withCamera, status) }
                        .also { prepared = it }
                if (countdown.counts && !countdownSeen) {
                    delay(countdown.untilNoticeGoes())
                    services.notifications.post(NOTIFICATION_ID, counting(true))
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
            } catch (failure: SegmentWriterException) {
                preparing = null
                fail(
                    if (failure.reason == SegmentWriterException.Reason.WRITE_FAILED) {
                        RecordingBlocker.NO_SPACE
                    } else {
                        RecordingBlocker.NO_ENCODER
                    }
                )
            } finally {
                prepared?.let(::abandon)
            }
        }
    }

    private fun recordingNotification(startedAt: Long, withCamera: Boolean) =
        services.notifications.recording(startedAt, withCamera, stopping = false, studio = true)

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
        withCamera: Boolean,
        status: LiveRecording,
    ): Prepared {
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
        val bitrate = VideoFormat.studioBitrate(format.width, format.height, format.fps)
        val cameraFormat =
            studioCameraFormat(quality, framesPerSecond, VideoEncoderCapabilities::capFrameRate)
                .takeIf { withCamera }
                ?.let {
                    VideoFormat(
                        it.width,
                        it.height,
                        it.fps,
                        VideoFormat.studioCameraBitrate(it.width, it.height, it.fps),
                    )
                }
        val id = projects.create()
        val feed =
            LiveRecordingFeed(
                status,
                projects.directory(id),
                RecordingReadiness.forecast(
                    RecordingKind.STUDIO,
                    bitrate + (cameraFormat?.bitrate ?: 0),
                ),
                scope,
                oneApp = intent.getBooleanExtra(EXTRA_ONE_APP, false),
                onNoSpace = { stop(ScreenRecordingStop.NO_SPACE) },
            )
        try {
            val writer =
                writers.writer(
                    StudioWriterTrack.SCREEN,
                    projects.screen(id),
                    VideoFormat(format.width, format.height, format.fps, bitrate),
                    onFailure = {
                        main.post {
                            writerFailure = it.reason
                            stop(ScreenRecordingStop.FAILED)
                        }
                    },
                    onSegment = feed::recorded,
                    onStart = { main.post { firstFrame(it) } },
                )
            val pipeline =
                ScreenPipeline.open(
                    this,
                    projection,
                    size,
                    format.fps,
                    writer,
                ) {
                    main.post { stop(ScreenRecordingStop.FAILED) }
                }
            val camera = cameraFormat?.let { openCamera(projects.camera(id), it, feed) }
            return Prepared(id, size, feed, pipeline, camera)
        } catch (error: SegmentWriterException) {
            projects.delete(id)
            throw error
        } catch (_: IOException) {
            projects.delete(id)
            throw SegmentWriterException(SegmentWriterException.Reason.WRITE_FAILED)
        }
    }

    private fun abandon(prepared: Prepared) {
        prepared.audio?.stop()
        prepared.feed.stop()
        prepared.camera?.cancel()
        prepared.pipeline.cancel { projects.delete(prepared.id) }
    }

    private fun begin(intent: Intent, prepared: Prepared, start: RecordingStart) {
        prepared.pipeline.begin(start)
        prepared.camera?.begin(start)
        clearCountdownRequest()
        val status = prepared.feed.live
        val id = prepared.id
        val stops = ScreenRecordingStops(scope, ScreenRecordingStops.FREE_LIMIT, onStop = ::finish)
        val statusBar =
            AppStatusBar(
                intent.getIntExtra(EXTRA_STATUS_BAR, 0),
                intent.getBooleanExtra(EXTRA_STATUS_BAR_TURNED, false),
            )
        startedAt = System.currentTimeMillis() - (CaptureClock.nowNs() - start.atNs) / 1_000_000
        clock = RecordingClock(startedAt)
        recording =
            Recording(
                id,
                "Studio Recording " +
                    LocalDateTime.now()
                        .format(
                            DateTimeFormatter.ofLocalizedDateTime(
                                FormatStyle.MEDIUM,
                                FormatStyle.SHORT,
                            )
                        ),
                prepared.size,
                prepared.pipeline,
                prepared.audio,
                prepared.camera,
                stops,
                statusBar,
                prepared.feed,
                listOfNotNull(measureInsets(statusBar)),
            )
        status.limitMillis = stops.limit?.inWholeMilliseconds
        status.stage = RecordingStage.RECORDING
        microphoneOn.value = prepared.audio?.microphone?.on
        StudioAssembly.recording(id)
        live = id
        saveProgress()
        services.notifications.post(
            NOTIFICATION_ID,
            recordingNotification(startedAt, withCamera = prepared.camera != null),
        )
        state.value = StudioRecordingState.Recording(startedAt)
        prepared.feed.watchSpace()
        prepared.feed.followCap((application as CapApplication).window.shows, ::saveProgress)
        getSystemService(DisplayManager::class.java).registerDisplayListener(rotations, main)
        ContextCompat.registerReceiver(
            this,
            screenOff,
            IntentFilter(Intent.ACTION_SCREEN_OFF),
            ContextCompat.RECEIVER_NOT_EXPORTED,
        )
        if (intent.getBooleanExtra(EXTRA_OVERLAY, false)) {
            overlay = overlay ?: overlay(status)
            overlay?.begin(withCamera = false)
        }
        scope.launch {
            val unlimited =
                screenRecordingIsUnlimited(services.api) {
                    services.recordingCoordinator.session?.plan
                }
            if (unlimited) {
                stops.lift()
                status.limitMillis = null
            }
        }
    }

    private fun openCamera(
        file: File,
        format: VideoFormat,
        feed: LiveRecordingFeed,
    ): CameraTrack? {
        val renderer =
            try {
                GlFrameRenderer()
            } catch (_: IllegalStateException) {
                return null
            }
        renderer.setDisplayRotation(ContextCompat.getDisplayOrDefault(this).rotation * 90)
        val writer =
            try {
                writers.writer(
                    StudioWriterTrack.CAMERA,
                    file,
                    format,
                    onFailure = {},
                    onSegment = feed::recordedCamera,
                    onStart = { main.post(::saveProgress) },
                )
            } catch (_: SegmentWriterException) {
                renderer.release()
                return null
            } catch (_: IOException) {
                renderer.release()
                return null
            }
        val capture =
            CameraCapture(
                this,
                renderer,
                targetWidth = format.height,
                targetHeight = format.width,
                targetFrameRate = format.fps,
            ) {}
        renderer.encodeInto(writer, format.width, format.height)
        capture.open(BubbleCamera.facing.value)
        return CameraTrack(renderer, capture, writer, format.width, format.height)
    }

    private fun firstFrame(originUs: Long) {
        if (recording == null) return
        status?.started(originUs)
        clock.begin(System.currentTimeMillis() - (CaptureClock.nowUs() - originUs) / 1_000)
        startedAt = clock.startedAt
        saveProgress()
        if (state.value is StudioRecordingState.Recording) {
            state.value = StudioRecordingState.Recording(clock.startedAt, clock.pausedAt)
        }
    }

    private fun togglePause() {
        val current = recording ?: return
        val now = System.currentTimeMillis()
        val nowUs = CaptureClock.nowUs()
        if (clock.isPaused) {
            clock.resume(now)
            current.pauses =
                current.pauses.map { if (it.endUs == null) it.copy(endUs = nowUs) else it }
            current.pipeline.writer.resume(nowUs)
            status?.resumed(nowUs)
            current.camera?.writer?.resume(nowUs)
            current.stops.resume()
        } else {
            clock.pause(now)
            current.pauses = current.pauses + CapturePause(nowUs)
            current.pipeline.writer.pause(nowUs)
            status?.paused(nowUs)
            current.camera?.writer?.pause(nowUs)
            current.stops.pause()
        }
        saveProgress()
        state.value = StudioRecordingState.Recording(clock.startedAt, clock.pausedAt)
        services.notifications.post(
            NOTIFICATION_ID,
            services.notifications.recording(
                clock.startedAt,
                current.camera != null,
                stopping = false,
                studio = true,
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
                onShown = ::controlsShown,
            )
            .takeIf(RecordingOverlay::show)

    private fun controlsShown(controls: OverlayBounds?, display: Size, open: Boolean) {
        val current = recording ?: return
        val picture = StudioTrack(current.size.width, current.size.height)
        current.feed.controls(
            controls?.let { PictureArea.of(it, display.width, display.height, picture) },
            open,
        )
    }

    private fun dismissOverlay() {
        overlay?.dismiss()
        overlay = null
    }

    private fun stop(reason: ScreenRecordingStop) {
        val current = recording
        when {
            current != null -> current.stops.stop(reason)
            preparing == null -> if (state.value == StudioRecordingState.Idle) stopSelf()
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
        state.value = StudioRecordingState.Idle
        status?.let(LiveRecordings::drop)
        end()
    }

    private fun discard() {
        val current = recording ?: return stop(ScreenRecordingStop.APP)
        recording = null
        dismissOverlay()
        current.stops.lift()
        current.feed.stop()
        status?.let(LiveRecordings::drop)
        unregisterReceiver(screenOff)
        current.audio?.stop()
        current.camera?.cancel()
        current.pipeline.cancel {
            main.post {
                projects.delete(current.id)
                state.value = StudioRecordingState.Idle
                end()
            }
        }
        releaseProjection()
    }

    private fun finish(reason: ScreenRecordingStop) {
        val current = recording ?: return
        recording = null
        dismissOverlay()
        state.value = StudioRecordingState.Saving
        status?.stage = RecordingStage.SAVING
        current.feed.saving()
        unregisterReceiver(screenOff)
        services.notifications.post(
            NOTIFICATION_ID,
            services.notifications.recording(
                clock.startedAt,
                current.camera != null,
                stopping = true,
                studio = true,
            ),
        )
        val stopUs = CaptureClock.nowUs()
        ready.value = null
        scope.launch(start = CoroutineStart.UNDISPATCHED) {
            launch(Dispatchers.Default) { current.audio?.stop() }
            // The editor opens on it, and its start is in the file long before Stop.
            val opening =
                launch(Dispatchers.IO) {
                    val draft = draft(current)
                    OpeningPicture.keep(projects, draft, beingWritten = true)
                    if (!capOnScreen()) return@launch
                    ready.value =
                        OpeningPicture.read(projects, draft)?.let { StudioAhead(draft, it) }
                }
            val camera =
                current.camera?.let {
                    async(start = CoroutineStart.UNDISPATCHED) { it.finish(stopUs) }
                }
            val screen = current.pipeline.finish(stopUs)
            val filmed = camera?.await()
            withTimeoutOrNull(OPENING_MILLIS) { opening.join() }
            conclude(current, reason, screen, filmed)
        }
        releaseProjection()
    }

    private suspend fun conclude(
        current: Recording,
        reason: ScreenRecordingStop,
        screen: Result<Double>,
        camera: Result<Double>?,
    ) {
        val unfinished = screen.isFailure
        val end =
            withContext(Dispatchers.IO) {
                (if (unfinished) RecordingEnd.WRITE_FAILED else reason.end(writerFailure))
                    .explained {
                        RecordingReadiness.spaceLeft(
                            this@StudioRecordingService,
                            RecordingKind.STUDIO,
                        )
                    }
            }
        var saved = false
        val outcome =
            withContext(Dispatchers.IO) {
                try {
                    projects.saveDraft(draft(current, end.cut))
                } catch (_: IOException) {
                    if (projects.draft(current.id) == null) {
                        return@withContext StudioAssembled.Unfinished
                    }
                }
                StudioAssembly.assemble(projects, current.id)
            }
        current.feed.stop()
        LiveRecordings.end(
            current.feed.live,
            end,
            kept = outcome != StudioAssembled.Lost,
        )
        val whole = (outcome as? StudioAssembled.Saved)?.project?.takeIf { capOnScreen() }
        ready.update { ahead ->
            if (whole != null && ahead != null) StudioAhead(whole, ahead.picture) else null
        }
        when (outcome) {
            is StudioAssembled.Saved -> {
                val seconds = outcome.project.recording.duration
                val ending = end.cut?.message(resources, seconds)
                saved = announce(outcome.project, ending, lost = camera?.isFailure == true)
                // Opening it takes the notice away, so the notice has to be there first.
                state.value = StudioRecordingState.Saved(outcome.project.id, ending)
            }
            StudioAssembled.Unfinished -> {
                state.value = StudioRecordingState.Idle
                services.notifications.post(
                    PROBLEM_NOTIFICATION_ID,
                    services.notifications.recordingFailed(
                        getString(R.string.studio_recording_unfinished)
                    ),
                )
            }
            StudioAssembled.Lost -> {
                withContext(Dispatchers.IO) { projects.delete(current.id) }
                state.value = StudioRecordingState.Idle
                if (
                    reason != ScreenRecordingStop.APP && reason != ScreenRecordingStop.NOTIFICATION
                ) {
                    services.notifications.post(
                        PROBLEM_NOTIFICATION_ID,
                        services.notifications.recordingFailed(
                            getString(R.string.studio_recording_failed)
                        ),
                    )
                }
            }
        }
        end(keepNotice = saved)
    }

    // The notice that said it was being saved becomes the one that says it is ready. With Cap on
    // screen its editor opens by itself, so only a loss is worth saying, and that stays until it
    // has been read. Returns whether the notice is to stay.
    private suspend fun announce(project: StudioProject, ending: String?, lost: Boolean): Boolean {
        val seconds = project.recording.duration
        val away = !capOnScreen()
        val picture =
            if (away)
                services.captureCards.picture(projects.screen(project.id), project.recording.cover)
            else null
        val said =
            ending ?: if (lost) getString(R.string.studio_recording_kept, seconds.toInt()) else null
        fun say(id: Int, loud: Boolean) =
            services.notifications.post(
                id,
                services.notifications.studioSaved(project.id, project.title, picture, loud, said),
            )
        val card =
            services.captureCards.recording(project.id, picture, seconds) {
                if (said == null && services.notifications.isPosted(NOTIFICATION_ID)) {
                    say(NOTIFICATION_ID, loud = true)
                }
            }
        if (said != null) say(CUT_SHORT_NOTIFICATION_ID, loud = false)
        else if (away) say(NOTIFICATION_ID, loud = !card)
        return said == null && away
    }

    // How long it is comes from the finished file, so an interrupted recording and a normal one are
    // put together the same way.
    private fun draft(
        current: Recording,
        cut: RecordingCut? = RecordingCut.CAP_CLOSED,
    ): StudioProject {
        val screenOrigin = current.pipeline.writer.videoOriginUs
        val cameraOrigin = current.camera?.writer?.videoOriginUs
        return StudioProject(
            id = current.id,
            title = current.title,
            createdAt = startedAt,
            recording =
                StudioRecording(
                    duration = 0.0,
                    screen = StudioTrack(current.size.width, current.size.height),
                    camera = current.camera?.let { StudioTrack(it.width, it.height) },
                    microphone = current.audio?.microphone != null,
                    cameraOffset =
                        if (screenOrigin != null && cameraOrigin != null) {
                            (cameraOrigin - screenOrigin) / MICROS
                        } else {
                            0.0
                        },
                    insets = ScreenInsetsProbe.spans(current.insets, screenOrigin, current.pauses),
                    cap = current.feed.cap.sofar(),
                    cut = cut,
                ),
        )
    }

    private fun saveProgress() {
        val current = recording ?: return
        try {
            projects.saveDraft(draft(current))
        } catch (_: IOException) {}
    }

    private fun fail(blocker: RecordingBlocker) {
        status?.let { LiveRecordings.refuse(it, blocker) }
        services.notifications.post(
            PROBLEM_NOTIFICATION_ID,
            services.notifications.recordingFailed(getString(blocker.message)),
        )
        state.value = StudioRecordingState.Idle
        end()
    }

    private fun releaseProjection() {
        projection?.let {
            it.unregisterCallback(projectionStopped)
            it.stop()
        }
        projection = null
    }

    private fun end(keepNotice: Boolean = false) {
        dismissOverlay()
        preparing?.cancel()
        preparing = null
        getSystemService(DisplayManager::class.java).unregisterDisplayListener(rotations)
        live?.let(StudioAssembly::recorded)
        live = null
        releaseProjection()
        stopForeground(if (keepNotice) STOP_FOREGROUND_DETACH else STOP_FOREGROUND_REMOVE)
        stopSelf()
    }

    companion object {
        val microphoneOn = MutableStateFlow<Boolean?>(null)

        // Saving is worth no longer wait than this for the editor's first picture.
        private const val OPENING_MILLIS = 400L
        private const val ACTION_TOGGLE_PAUSE = "so.cap.mobile.studio-recording.toggle-pause"
        private const val ACTION_TOGGLE_MICROPHONE =
            "so.cap.mobile.studio-recording.toggle-microphone"
        private const val ACTION_START = "so.cap.mobile.studio-recording.start"
        private const val ACTION_STOP = "so.cap.mobile.studio-recording.stop"
        private const val ACTION_STOP_FROM_NOTIFICATION =
            "so.cap.mobile.studio-recording.stop-from-notification"
        private const val ACTION_DISCARD = "so.cap.mobile.studio-recording.discard"
        private const val ACTION_CANCEL_COUNTDOWN =
            "so.cap.mobile.studio-recording.cancel-countdown"
        private const val EXTRA_CONSENT = "consent"
        private const val EXTRA_MICROPHONE = "microphone"
        private const val EXTRA_CAMERA = "camera"
        private const val EXTRA_STATUS_BAR = "status-bar"
        private const val EXTRA_STATUS_BAR_TURNED = "status-bar-turned"
        private const val EXTRA_OVERLAY = "overlay"
        private const val EXTRA_QUALITY = "quality"
        private const val EXTRA_FPS = "fps"
        private const val EXTRA_COUNTDOWN = "countdown"
        private const val EXTRA_COUNTDOWN_SEEN = "countdown-seen"
        private const val EXTRA_ONE_APP = "one-app"
        private const val NOTIFICATION_ID = 5
        private const val PROBLEM_NOTIFICATION_ID = 6
        private const val CUT_SHORT_NOTIFICATION_ID = 11
        private const val MICROS = 1_000_000.0

        private val state = MutableStateFlow<StudioRecordingState>(StudioRecordingState.Idle)
        val current: StateFlow<StudioRecordingState> = state.asStateFlow()
        private val countdownRequested = AtomicBoolean(false)

        private val ready = MutableStateFlow<StudioAhead?>(null)

        /**
         * The recording being saved, once it has a picture. Its project is whole when it's saved.
         */
        val ahead: StateFlow<StudioAhead?> = ready.asStateFlow()

        fun forgetAhead() {
            ready.value = null
        }

        fun start(
            context: Context,
            consent: Intent,
            camera: Boolean,
            microphone: Boolean,
            statusBar: AppStatusBar,
            overlay: Boolean,
            quality: Int,
            framesPerSecond: Int,
            countdownSeconds: Int,
            countdownSeen: Boolean = true,
            oneApp: Boolean = false,
        ) {
            if (countdownSeconds > 0) countdownRequested.set(true)
            context.startForegroundService(
                Intent(context, StudioRecordingService::class.java)
                    .setAction(ACTION_START)
                    .putExtra(EXTRA_CONSENT, consent)
                    .putExtra(EXTRA_CAMERA, camera)
                    .putExtra(EXTRA_MICROPHONE, microphone)
                    .putExtra(EXTRA_STATUS_BAR, statusBar.height)
                    .putExtra(EXTRA_STATUS_BAR_TURNED, statusBar.turned)
                    .putExtra(EXTRA_OVERLAY, overlay)
                    .putExtra(EXTRA_QUALITY, quality)
                    .putExtra(EXTRA_FPS, framesPerSecond)
                    .putExtra(EXTRA_COUNTDOWN, countdownSeconds)
                    .putExtra(EXTRA_COUNTDOWN_SEEN, countdownSeen)
                    .putExtra(EXTRA_ONE_APP, oneApp)
            )
        }

        fun cancelCountdown(context: Context) {
            if (!countdownRequested.getAndSet(false)) return
            context.startService(
                Intent(context, StudioRecordingService::class.java)
                    .setAction(ACTION_CANCEL_COUNTDOWN)
            )
        }

        private fun clearCountdownRequest() {
            countdownRequested.set(false)
        }

        fun togglePause(context: Context) {
            if (state.value !is StudioRecordingState.Recording) return
            context.startService(
                Intent(context, StudioRecordingService::class.java).setAction(ACTION_TOGGLE_PAUSE)
            )
        }

        fun toggleMicrophone(context: Context) {
            if (state.value !is StudioRecordingState.Recording) return
            context.startService(
                Intent(context, StudioRecordingService::class.java)
                    .setAction(ACTION_TOGGLE_MICROPHONE)
            )
        }

        private fun settled(): Boolean =
            state.value !is StudioRecordingState.Recording &&
                state.value !is StudioRecordingState.Counting &&
                (LiveRecordings.current.value?.kind != RecordingKind.STUDIO ||
                    state.value == StudioRecordingState.Saving)

        fun stop(context: Context) {
            if (settled()) return
            context.startService(
                Intent(context, StudioRecordingService::class.java).setAction(ACTION_STOP)
            )
        }

        fun opened(projectId: String) {
            state.update {
                if (it is StudioRecordingState.Saved && it.projectId == projectId) {
                    StudioRecordingState.Idle
                } else {
                    it
                }
            }
        }

        fun opened(context: Context, projectId: String) {
            context.getSystemService(NotificationManager::class.java).cancel(NOTIFICATION_ID)
            opened(projectId)
        }

        fun reopen(projectId: String) {
            if (ScreenshotService.isProjectId(projectId)) finished(projectId)
        }

        fun finished(projectId: String, ending: String? = null) {
            state.compareAndSet(
                StudioRecordingState.Idle,
                StudioRecordingState.Saved(projectId, ending),
            )
        }

        suspend fun discard(context: Context) {
            if (settled()) return
            context.startService(
                Intent(context, StudioRecordingService::class.java).setAction(ACTION_DISCARD)
            )
            LiveRecordings.current.first { it?.kind != RecordingKind.STUDIO }
            state.first { it == StudioRecordingState.Idle }
        }

        fun togglePauseFromNotification(context: Context): PendingIntent =
            PendingIntent.getService(
                context,
                1,
                Intent(context, StudioRecordingService::class.java).setAction(ACTION_TOGGLE_PAUSE),
                PendingIntent.FLAG_IMMUTABLE,
            )

        fun stopFromNotification(context: Context): PendingIntent =
            PendingIntent.getService(
                context,
                0,
                Intent(context, StudioRecordingService::class.java)
                    .setAction(ACTION_STOP_FROM_NOTIFICATION),
                PendingIntent.FLAG_IMMUTABLE,
            )
    }
}

internal fun studioCameraFormat(
    quality: Int,
    framesPerSecond: Int,
    capFrameRate: (Int, Int, Int) -> Int?,
) = RecordingVideoFormats.camera(quality, framesPerSecond, landscape = false, capFrameRate)
