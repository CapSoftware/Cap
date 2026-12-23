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
import android.content.res.Configuration
import android.hardware.display.DisplayManager
import android.media.projection.MediaProjection
import android.media.projection.MediaProjectionManager
import android.os.Build
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.view.Display
import androidx.core.content.ContextCompat
import androidx.core.content.IntentCompat
import java.io.File
import java.io.IOException
import java.time.LocalDateTime
import java.time.format.DateTimeFormatter
import java.time.format.FormatStyle
import java.util.concurrent.atomic.AtomicBoolean
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.MainScope
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import so.cap.kit.RecordingClock
import so.cap.kit.StudioProject
import so.cap.kit.StudioRecording
import so.cap.kit.StudioTrack
import so.cap.media.CameraCapture
import so.cap.media.CaptureClock
import so.cap.media.GlFrameRenderer
import so.cap.media.ScreenCapture
import so.cap.media.ScreenSize
import so.cap.media.SegmentWriter
import so.cap.media.SegmentWriterException
import so.cap.media.TrackFiles
import so.cap.media.VideoEncoderCapabilities
import so.cap.media.VideoFormat
import so.cap.mobile.CapApplication
import so.cap.mobile.R
import so.cap.mobile.app.StudioProjects
import so.cap.mobile.features.record.RecordingVideoFormats

sealed interface StudioRecordingState {
    data object Idle : StudioRecordingState

    data class Counting(val recordingAt: Long) : StudioRecordingState

    data class Recording(override val startedAt: Long, override val pausedAt: Long? = null) :
        StudioRecordingState, TimedRecordingState {
        override val paused: Boolean
            get() = pausedAt != null

        override fun elapsed(nowMillis: Long): Long = (pausedAt ?: nowMillis) - startedAt
    }

    data object Saving : StudioRecordingState

    data class Saved(val projectId: String) : StudioRecordingState
}

class StudioRecordingService : Service() {
    private class CameraTrack(
        val renderer: GlFrameRenderer,
        val capture: CameraCapture,
        val writer: SegmentWriter,
        val width: Int,
        val height: Int,
    )

    private class Recording(
        val id: String,
        val title: String,
        val size: ScreenSize,
        val writer: SegmentWriter,
        val capture: ScreenCapture,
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
    private var countdown: Job? = null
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
        scope.cancel()
        super.onDestroy()
    }

    private fun busy(): Boolean =
        state.value is StudioRecordingState.Counting || state.value == StudioRecordingState.Saving

    private fun granted(permission: String): Boolean =
        checkSelfPermission(permission) == PackageManager.PERMISSION_GRANTED

    private fun start(intent: Intent) {
        if (projection != null || recording != null || busy()) return
        val status = LiveRecordings.begin(RecordingKind.STUDIO)
        this.status = status
        val countdownSeconds = intent.getIntExtra(EXTRA_COUNTDOWN, 0)
        if (countdownSeconds <= 0) {
            begin(intent)
            return
        }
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
        val countdownMillis = countdownSeconds * 1000L
        val recordingAt = System.currentTimeMillis() + countdownMillis
        startForeground(
            NOTIFICATION_ID,
            services.notifications.recordingCountdown(
                recordingAt,
                stopFromNotification(this),
            ),
            types,
        )
        RecordingReadiness.obstacle(this, RecordingKind.STUDIO)?.let {
            return fail(it)
        }
        status.recordingAt = recordingAt
        state.value = StudioRecordingState.Counting(recordingAt)
        countdown = scope.launch {
            delay(countdownMillis)
            if (state.value !is StudioRecordingState.Counting) return@launch
            countdown = null
            clearCountdownRequest()
            begin(intent)
        }
    }

    private fun begin(intent: Intent) {
        if (projection != null) return
        val consent = IntentCompat.getParcelableExtra(intent, EXTRA_CONSENT, Intent::class.java)
        val audioGranted = granted(Manifest.permission.RECORD_AUDIO)
        val microphone = intent.getBooleanExtra(EXTRA_MICROPHONE, false) && audioGranted
        val withCamera =
            intent.getBooleanExtra(EXTRA_CAMERA, false) && granted(Manifest.permission.CAMERA)
        val status = status ?: return
        writerFailure = null
        startedAt = System.currentTimeMillis()
        clock = RecordingClock(startedAt)
        var types = ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PROJECTION
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            if (microphone) types = types or ServiceInfo.FOREGROUND_SERVICE_TYPE_MICROPHONE
            if (withCamera) types = types or ServiceInfo.FOREGROUND_SERVICE_TYPE_CAMERA
        }
        startForeground(
            NOTIFICATION_ID,
            services.notifications.recording(
                startedAt,
                withCamera,
                stopping = false,
                studio = true,
            ),
            types,
        )
        RecordingReadiness.obstacle(this, RecordingKind.STUDIO)?.let {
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
        val id = projects.create()
        val quality = intent.getIntExtra(EXTRA_QUALITY, 1080)
        val framesPerSecond = intent.getIntExtra(EXTRA_FPS, 60)
        val display = ScreenSize.of(this)
        val screenFormat =
            screenRecordingFormat(
                display.width,
                display.height,
                quality,
                framesPerSecond,
                VideoEncoderCapabilities::capFrameRate,
            )
        val size = ScreenSize(screenFormat.width, screenFormat.height)
        val cameraFormat =
            studioCameraFormat(quality, framesPerSecond, VideoEncoderCapabilities::capFrameRate)
        val screenSegments = projects.screenSegments(id).apply { mkdirs() }
        val bitrate = VideoFormat.screenBitrate(screenFormat.width, screenFormat.height)
        val feed =
            LiveRecordingFeed(
                status,
                screenSegments,
                RecordingReadiness.forecast(
                    RecordingKind.STUDIO,
                    bitrate + if (withCamera) VideoFormat.CAMERA_BITRATE else 0,
                ),
                scope,
                onNoSpace = { stop(ScreenRecordingStop.NO_SPACE) },
            )
        val writer =
            try {
                writers.writer(
                    StudioWriterTrack.SCREEN,
                    screenSegments,
                    VideoFormat(
                        screenFormat.width,
                        screenFormat.height,
                        screenFormat.fps,
                        bitrate,
                    ),
                    onFailure = {
                        main.post {
                            writerFailure = it.reason
                            stop(ScreenRecordingStop.FAILED)
                        }
                    },
                    onSegment = {
                        feed.recorded(it)
                        main.post(::saveProgress)
                    },
                    onStart = { main.post { firstFrame(it) } },
                )
            } catch (_: SegmentWriterException) {
                projects.delete(id)
                return fail(RecordingBlocker.NO_ENCODER)
            }
        val capture =
            try {
                ScreenCapture(
                    started,
                    size,
                    resources.configuration.densityDpi,
                    screenFormat.fps,
                    writer.inputSurface,
                    repeatsStillFrames = true,
                ) {
                    main.post { stop(ScreenRecordingStop.FAILED) }
                }
            } catch (_: IllegalStateException) {
                writer.cancel {
                    main.post {
                        projects.delete(id)
                        fail(RecordingBlocker.NO_ENCODER)
                    }
                }
                return
            }
        val camera =
            if (withCamera) startCamera(projects.cameraSegments(id), cameraFormat, feed) else null
        val stops = ScreenRecordingStops(scope, ScreenRecordingStops.FREE_LIMIT, onStop = ::finish)
        val statusBar =
            AppStatusBar(
                intent.getIntExtra(EXTRA_STATUS_BAR, 0),
                intent.getBooleanExtra(EXTRA_STATUS_BAR_TURNED, false),
            )
        val audio = startScreenAudio(started, writer, microphone, audioGranted, feed)
        microphoneOn.value = audio?.microphone?.on
        val begun =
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
                size,
                writer,
                capture,
                audio,
                camera,
                stops,
                statusBar,
                feed,
                listOfNotNull(measureInsets(statusBar)),
            )
        recording = begun
        feed.watchSpace()
        status.limitMillis = stops.limit?.inWholeMilliseconds
        status.stage = RecordingStage.RECORDING
        StudioAssembly.recording(id)
        live = id
        saveProgress()
        getSystemService(DisplayManager::class.java).registerDisplayListener(rotations, main)
        ContextCompat.registerReceiver(
            this,
            screenOff,
            IntentFilter(Intent.ACTION_SCREEN_OFF),
            ContextCompat.RECEIVER_NOT_EXPORTED,
        )
        state.value = StudioRecordingState.Recording(startedAt)
        if (intent.getBooleanExtra(EXTRA_OVERLAY, false)) {
            overlay =
                RecordingOverlay(
                        this,
                        services.capture,
                        scope,
                        clock,
                        onPauseToggle = ::togglePause,
                        onStop = { stop(ScreenRecordingStop.OVERLAY) },
                    )
                    .takeIf { it.show(withCamera = false) }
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

    private fun startCamera(
        directory: File,
        format: so.cap.kit.RecordingJob.Format,
        feed: LiveRecordingFeed,
    ): CameraTrack? {
        directory.mkdirs()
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
                    directory,
                    VideoFormat(
                        format.width,
                        format.height,
                        format.fps,
                        VideoFormat.CAMERA_BITRATE,
                    ),
                    onFailure = {},
                    onSegment = {
                        feed.recordedCamera(it)
                        main.post(::saveProgress)
                    },
                )
            } catch (_: SegmentWriterException) {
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
        capture.open(
            if (hasFrontCamera(this)) CameraCapture.Facing.FRONT else CameraCapture.Facing.BACK
        )
        renderer.startEncoding(writer.inputSurface, format.width, format.height) {}
        return CameraTrack(renderer, capture, writer, format.width, format.height)
    }

    private fun firstFrame(originUs: Long) {
        if (recording == null) return
        status?.started(originUs)
        clock.begin(System.currentTimeMillis() - (CaptureClock.nowUs() - originUs) / 1_000)
        startedAt = clock.startedAt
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
            current.writer.resume(nowUs)
            status?.resumed(nowUs)
            current.camera?.writer?.resume(nowUs)
            current.stops.resume()
        } else {
            clock.pause(now)
            current.pauses = current.pauses + CapturePause(nowUs)
            current.writer.pause(nowUs)
            status?.paused(nowUs)
            current.camera?.writer?.pause(nowUs)
            current.stops.pause()
        }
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

    private fun dismissOverlay() {
        overlay?.dismiss()
        overlay = null
    }

    private fun stop(reason: ScreenRecordingStop) {
        if (state.value is StudioRecordingState.Counting) {
            cancelCountdown()
            return
        }
        val current = recording
        if (current != null) {
            current.stops.stop(reason)
        } else if (state.value == StudioRecordingState.Idle) {
            stopSelf()
        }
    }

    private fun cancelCountdown() {
        clearCountdownRequest()
        countdown?.cancel()
        countdown = null
        if (state.value !is StudioRecordingState.Counting) {
            if (recording == null && projection == null) stopSelf()
            return
        }
        state.value = StudioRecordingState.Idle
        status?.let(LiveRecordings::drop)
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
        status?.let(LiveRecordings::drop)
        unregisterReceiver(screenOff)
        current.audio?.stop()
        current.camera?.let { camera ->
            camera.capture.close()
            camera.renderer.stopEncoding { camera.writer.cancel { camera.renderer.release() } }
        }
        current.capture.stop {
            current.writer.cancel {
                main.post {
                    projects.delete(current.id)
                    state.value = StudioRecordingState.Idle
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
        state.value = StudioRecordingState.Saving
        status?.stage = RecordingStage.SAVING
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
        current.audio?.stop()
        val stopUs = CaptureClock.nowUs()
        current.capture.stop {
            current.writer.finish(stopUs) { screen ->
                main.post {
                    val camera = current.camera
                    if (camera == null) {
                        conclude(current, reason, screen, null)
                    } else {
                        camera.capture.close()
                        camera.renderer.stopEncoding {
                            camera.writer.finish(stopUs) { result ->
                                main.post {
                                    camera.renderer.release()
                                    conclude(current, reason, screen, result)
                                }
                            }
                        }
                    }
                }
            }
        }
        releaseProjection()
    }

    private fun conclude(
        current: Recording,
        reason: ScreenRecordingStop,
        screen: Result<Double>,
        camera: Result<Double>?,
    ) {
        scope.launch {
            val outcome =
                withContext(Dispatchers.IO) {
                    try {
                        val draft =
                            draft(current, screen, camera)
                                ?: return@withContext StudioAssembled.Lost
                        projects.saveDraft(draft)
                    } catch (_: IOException) {
                        return@withContext StudioAssembled.Unfinished
                    }
                    if (screen.writeFailed() || camera?.writeFailed() == true) {
                        return@withContext StudioAssembled.Unfinished
                    }
                    StudioAssembly.assemble(projects, current.id)
                }
            current.feed.stop()
            LiveRecordings.end(
                current.feed.live,
                reason.end(writerFailure),
                kept = outcome != StudioAssembled.Lost,
            )
            when (outcome) {
                is StudioAssembled.Saved -> {
                    state.value = StudioRecordingState.Saved(outcome.project.id)
                    val unfinished =
                        screen.unfinishedKept() != null || camera?.unfinishedKept() != null
                    val kept = outcome.project.recording.duration.toInt()
                    services.notifications.post(
                        SAVED_NOTIFICATION_ID,
                        if (unfinished) {
                            services.notifications.studioSaved(
                                getString(R.string.studio_recording_kept, kept)
                            )
                        } else {
                            services.notifications.studioSaved()
                        },
                    )
                    services.captureCards.recording(
                        projects.screen(outcome.project.id),
                        outcome.project.recording.duration,
                    )
                }
                StudioAssembled.Unfinished -> {
                    state.value = StudioRecordingState.Idle
                    services.notifications.post(
                        SAVED_NOTIFICATION_ID,
                        services.notifications.recordingFailed(
                            getString(R.string.studio_recording_unfinished)
                        ),
                    )
                }
                StudioAssembled.Lost -> {
                    withContext(Dispatchers.IO) { projects.delete(current.id) }
                    state.value = StudioRecordingState.Idle
                    if (
                        reason != ScreenRecordingStop.APP &&
                            reason != ScreenRecordingStop.NOTIFICATION
                    ) {
                        services.notifications.post(
                            SAVED_NOTIFICATION_ID,
                            services.notifications.recordingFailed(
                                getString(R.string.studio_recording_failed)
                            ),
                        )
                    }
                }
            }
            end()
        }
    }

    private fun draft(
        current: Recording,
        screen: Result<Double>,
        camera: Result<Double>?,
    ): StudioProject? {
        val duration =
            if (screen.writeFailed()) {
                if (!TrackFiles.hasVideoPrefix(projects.screenSegments(current.id))) return null
                0.0
            } else {
                (screen.getOrNull() ?: screen.unfinishedKept())?.takeIf {
                    it >= StudioAssembly.MIN_DURATION
                } ?: return null
            }
        val cameraDuration =
            camera
                ?.let { result -> result.getOrNull() ?: result.unfinishedKept() }
                ?.takeIf { it > 0.0 }
        val hasCamera = cameraDuration != null || camera?.writeFailed() == true
        return draft(current, duration, cameraDuration, hasCamera)
    }

    private fun draft(
        current: Recording,
        duration: Double,
        cameraDuration: Double?,
        hasCamera: Boolean,
    ): StudioProject {
        val screenOrigin = current.writer.videoOriginUs
        val cameraOrigin = current.camera?.writer?.videoOriginUs
        return StudioProject(
            id = current.id,
            title = current.title,
            createdAt = startedAt,
            recording =
                StudioRecording(
                    duration = duration,
                    screen = StudioTrack(current.size.width, current.size.height),
                    camera =
                        current.camera
                            ?.let { StudioTrack(it.width, it.height) }
                            .takeIf { hasCamera },
                    microphone = current.audio?.microphone != null,
                    cameraOffset =
                        if (hasCamera && screenOrigin != null && cameraOrigin != null) {
                            (cameraOrigin - screenOrigin) / MICROS
                        } else {
                            0.0
                        },
                    insets = ScreenInsetsProbe.spans(current.insets, screenOrigin, current.pauses),
                    cameraDuration = cameraDuration,
                ),
        )
    }

    private fun saveProgress() {
        val current = recording ?: return
        try {
            projects.saveDraft(
                draft(current, 0.0, cameraDuration = null, hasCamera = current.camera != null)
            )
        } catch (_: IOException) {}
    }

    private fun Result<Double>.writeFailed(): Boolean =
        (exceptionOrNull() as? SegmentWriterException)?.reason ==
            SegmentWriterException.Reason.WRITE_FAILED

    private fun Result<Double>.unfinishedKept(): Double? =
        (exceptionOrNull() as? SegmentWriterException)
            ?.takeIf { it.reason == SegmentWriterException.Reason.UNFINISHED }
            ?.keptSeconds

    private fun fail(blocker: RecordingBlocker) {
        status?.let { LiveRecordings.refuse(it, blocker) }
        services.notifications.post(
            SAVED_NOTIFICATION_ID,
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

    private fun end() {
        getSystemService(DisplayManager::class.java).unregisterDisplayListener(rotations)
        live?.let(StudioAssembly::recorded)
        live = null
        releaseProjection()
        stopForeground(STOP_FOREGROUND_REMOVE)
        stopSelf()
    }

    companion object {
        val microphoneOn = MutableStateFlow<Boolean?>(null)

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
        private const val NOTIFICATION_ID = 5
        private const val SAVED_NOTIFICATION_ID = 6
        private const val MICROS = 1_000_000.0

        private val state = MutableStateFlow<StudioRecordingState>(StudioRecordingState.Idle)
        val current: StateFlow<StudioRecordingState> = state.asStateFlow()
        private val countdownRequested = AtomicBoolean(false)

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

        fun stop(context: Context) {
            if (
                state.value !is StudioRecordingState.Recording &&
                    state.value !is StudioRecordingState.Counting
            ) {
                return
            }
            context.startService(
                Intent(context, StudioRecordingService::class.java).setAction(ACTION_STOP)
            )
        }

        fun opened(projectId: String) {
            state.compareAndSet(StudioRecordingState.Saved(projectId), StudioRecordingState.Idle)
        }

        fun finished(projectId: String) {
            state.compareAndSet(StudioRecordingState.Idle, StudioRecordingState.Saved(projectId))
        }

        suspend fun discard(context: Context) {
            if (
                state.value !is StudioRecordingState.Recording &&
                    state.value !is StudioRecordingState.Counting
            ) {
                return
            }
            context.startService(
                Intent(context, StudioRecordingService::class.java).setAction(ACTION_DISCARD)
            )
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
