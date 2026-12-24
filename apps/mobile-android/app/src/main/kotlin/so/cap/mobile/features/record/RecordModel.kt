package so.cap.mobile.features.record

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import java.time.LocalDateTime
import java.time.format.DateTimeFormatter
import java.time.format.FormatStyle
import kotlin.time.Duration
import kotlin.time.Duration.Companion.seconds
import kotlin.time.TimeMark
import kotlin.time.TimeSource
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.receiveAsFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import so.cap.kit.RecordingCut
import so.cap.kit.RecordingJob
import so.cap.kit.RecordingUploads
import so.cap.media.CameraCapture.Facing
import so.cap.media.SegmentWriterException
import so.cap.mobile.app.RecordingCoordinator
import so.cap.mobile.app.RecordingDefaults
import so.cap.mobile.app.SessionModel
import so.cap.mobile.app.Toast
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.services.ScreenRecordingState

sealed interface RecordPhase {
    data object Preparing : RecordPhase

    data object CameraDenied : RecordPhase

    data class Unavailable(val message: String) : RecordPhase

    data object Ready : RecordPhase

    data class Recording(
        val startedAt: TimeMark,
        val pausedAt: TimeMark? = null,
        val pausedBefore: Duration = Duration.ZERO,
        val elapsedAtPause: Duration? = null,
    ) : RecordPhase {
        val paused: Boolean
            get() = pausedAt != null

        fun elapsedNow(): Duration = elapsedAtPause ?: (startedAt.elapsedNow() - pausedBefore)
    }

    data object Finishing : RecordPhase
}

enum class RecordMode {
    CAMERA,
    SCREEN,
}

sealed interface ScreenCommand {
    data object AskConsent : ScreenCommand

    data object Stop : ScreenCommand
}

sealed interface RecorderCommand {
    data class Open(val facing: Facing) : RecorderCommand

    data object Flip : RecorderCommand

    data object Close : RecorderCommand

    data class Zoom(val ratio: Float) : RecorderCommand

    data class Focus(val x: Float, val y: Float, val width: Int, val height: Int) : RecorderCommand

    data class Rotate(val degrees: Int) : RecorderCommand

    data class Start(val job: RecordingJob, val microphoneOn: Boolean) : RecorderCommand

    data object Stop : RecorderCommand

    data class SetPaused(val paused: Boolean) : RecorderCommand

    data class SetMicrophone(val enabled: Boolean) : RecorderCommand

    data object Cancel : RecorderCommand
}

class RecordModel(
    private val session: SessionModel,
    private val recordings: RecordingUploads,
    private val coordinator: RecordingCoordinator,
    var folderId: String?,
    private val scope: CoroutineScope,
    private val timeSource: TimeSource = TimeSource.Monotonic,
    private val now: () -> LocalDateTime = LocalDateTime::now,
    private val defaults: RecordingDefaults = RecordingDefaults(),
    private val capVideoFrameRate: (Int, Int, Int) -> Int? = { _, _, fps -> fps },
    initialScreen: ScreenRecordingState = ScreenRecordingState.Idle,
) {
    private val channel = Channel<RecorderCommand>(Channel.UNLIMITED)

    val commands: Flow<RecorderCommand> = channel.receiveAsFlow()

    private val screenChannel = Channel<ScreenCommand>(Channel.UNLIMITED)

    val screenCommands: Flow<ScreenCommand> = screenChannel.receiveAsFlow()

    var mode by
        mutableStateOf(
            if (initialScreen == ScreenRecordingState.Idle) RecordMode.CAMERA else RecordMode.SCREEN
        )
        private set

    var screen by mutableStateOf(initialScreen)
        private set

    var screenMicrophone by mutableStateOf(defaults.microphoneOn)
        private set

    var phase: RecordPhase by mutableStateOf(RecordPhase.Preparing)
        private set

    var facing by mutableStateOf(Facing.FRONT)
        private set

    var hasMicrophone by mutableStateOf(false)
        private set

    var zoom by mutableStateOf(1f)
        private set

    var zoomRange by mutableStateOf(1f..1f)
        private set

    var isFlipping by mutableStateOf(false)
        private set

    private var cameraAudioAvailable by mutableStateOf(false)
    private var jobId: String? = null
    private var limitJob: Job? = null
    private var stopping = false
    private var limitReached = false
    private var wantsCamera = false
    private var cameraRunning = false
    private var rotation = 0
    private var recordingRotation: Int? = null
    private var starting = false
    private var stateVersion = 0

    val recordingQuality: Int
        get() = defaults.quality

    val recordingFramesPerSecond: Int
        get() = defaults.framesPerSecond

    val isRecording: Boolean
        get() = phase is RecordPhase.Recording

    val limit: Duration?
        get() = if (session.isPro) null else FREE_LIMIT

    val cameraMicrophoneOn: Boolean?
        get() =
            if (isRecording && !cameraAudioAvailable) null else screenMicrophone && hasMicrophone

    fun microphoneStartFailed(jobId: String) {
        if (this.jobId != jobId || !cameraAudioAvailable) return
        cameraAudioAvailable = false
        session.toasts.show(
            "Microphone unavailable. Recording video without sound.",
            CapIcons.Warning,
            Toast.Style.Error,
        )
    }

    fun updateMicrophonePermission(granted: Boolean) {
        hasMicrophone = granted
    }

    fun prepare(cameraGranted: Boolean, microphoneGranted: Boolean) {
        wantsCamera = true
        if (session.plan == null) session.refreshPlan()
        val current = phase
        if (
            current != RecordPhase.Preparing &&
                current != RecordPhase.CameraDenied &&
                current !is RecordPhase.Unavailable
        ) {
            return
        }
        updateMicrophonePermission(microphoneGranted)
        if (!cameraGranted) {
            phase = RecordPhase.CameraDenied
            return
        }
        phase = RecordPhase.Preparing
        if (mode == RecordMode.CAMERA) send(RecorderCommand.Open(facing))
    }

    fun pause() {
        stateVersion++
        wantsCamera = false
        stop()
        cameraRunning = false
        isFlipping = false
        send(RecorderCommand.Close)
        if (phase == RecordPhase.Ready || phase is RecordPhase.Unavailable) {
            phase = RecordPhase.Preparing
        }
    }

    fun teardown() {
        stateVersion++
        if (isRecording) discard()
        wantsCamera = false
        cameraRunning = false
        send(RecorderCommand.Close)
    }

    fun flip() {
        if (isFlipping || !(phase == RecordPhase.Ready || isRecording)) return
        isFlipping = true
        send(RecorderCommand.Flip)
    }

    fun setDisplayRotation(degrees: Int) {
        rotation = degrees
        val recording = recordingRotation
        if (recording != null) {
            if ((degrees - recording) % 180 != 0) return
            recordingRotation = degrees
        }
        send(RecorderCommand.Rotate(degrees))
    }

    suspend fun record() {
        if (phase != RecordPhase.Ready || starting) return
        starting = true
        val version = stateVersion
        val rotationAtStart = rotation
        val format =
            try {
                withContext(Dispatchers.Default) {
                    RecordingVideoFormats.camera(
                        defaults.quality,
                        defaults.framesPerSecond,
                        rotationAtStart % 180 != 0,
                        capVideoFrameRate,
                    )
                }
            } finally {
                starting = false
            }
        if (phase != RecordPhase.Ready || version != stateVersion || rotationAtStart != rotation) {
            return
        }
        val job =
            RecordingJob(
                userId = session.credentials.userId,
                title = title(now()),
                format = format,
                organizationId = session.organizationId,
                folderId = folderId,
                hasAudio = hasMicrophone,
            )
        jobId = job.id
        cameraAudioAvailable = job.hasAudio
        recordingRotation = rotationAtStart
        stopping = false
        limitReached = false
        RecordingUploads.markActive(job.id, true)
        coordinator.activeModel = this
        recordings.begin(job)
        send(RecorderCommand.Start(job, screenMicrophone))
        phase = RecordPhase.Recording(timeSource.markNow())
        armLimit(phase as RecordPhase.Recording)
    }

    fun toggleRecordingPause() {
        val recording = phase as? RecordPhase.Recording ?: return
        val now = timeSource.markNow()
        val updated =
            if (recording.paused) {
                val pausedAt = checkNotNull(recording.pausedAt)
                recording.copy(
                    pausedAt = null,
                    pausedBefore = recording.pausedBefore + pausedAt.elapsedNow(),
                    elapsedAtPause = null,
                )
            } else {
                val elapsed = recording.startedAt.elapsedNow() - recording.pausedBefore
                recording.copy(pausedAt = now, elapsedAtPause = elapsed)
            }
        phase = updated
        armLimit(updated)
        send(RecorderCommand.SetPaused(!recording.paused))
    }

    private fun armLimit(recording: RecordPhase.Recording) {
        limitJob?.cancel()
        if (recording.paused) return
        val remaining = FREE_LIMIT - recording.elapsedNow()
        limitJob = scope.launch {
            delay(if (remaining < Duration.ZERO) Duration.ZERO else remaining)
            if (session.isPro) return@launch
            limitReached = true
            session.toasts.show(
                "Stopped at 5 minutes, the free plan limit. Cap Pro has no limit.",
                CapIcons.Clock,
                Toast.Style.Info,
            )
            stop()
        }
    }

    fun stop() {
        if (!isRecording || stopping || jobId == null) return
        stopping = true
        limitJob?.cancel()
        phase = RecordPhase.Finishing
        send(RecorderCommand.Stop)
    }

    fun discard() {
        val jobId = jobId ?: return
        if (!isRecording && phase != RecordPhase.Finishing) return
        limitJob?.cancel()
        send(RecorderCommand.Cancel)
        RecordingUploads.markActive(jobId, false)
        throwAway(jobId)
        becomeReady()
    }

    fun uploadFailed(jobId: String) {
        if (jobId == this.jobId) stop()
    }

    fun recordingFinished(result: Result<Double>, cut: RecordingCut? = null) {
        val jobId = jobId ?: return
        if (phase != RecordPhase.Finishing) return
        val job = recordings.job(jobId)
        val duration = result.getOrElse { job?.recordedDuration ?: 0.0 }
        if (
            duration < MINIMUM_DURATION ||
                job == null ||
                (job.phase == RecordingJob.Phase.FAILED && job.recordedDuration == null)
        ) {
            RecordingUploads.markActive(jobId, false)
            session.toasts.show(
                "Recording was too short",
                CapIcons.Record,
                Toast.Style.Info,
            )
            throwAway(jobId)
            becomeReady()
            return
        }
        recordings.finish(jobId, duration, if (limitReached) RecordingCut.TIME_LIMIT else cut)
        RecordingUploads.markActive(jobId, false)
        this.jobId = null
        coordinator.cameraRecordingStopped(jobId)
        val failure = result.exceptionOrNull() as? SegmentWriterException
        if (failure?.reason == SegmentWriterException.Reason.UNFINISHED) {
            session.toasts.show(
                "Couldn't finish saving, ${duration.toInt()} s kept",
                CapIcons.Warning,
                Toast.Style.Error,
            )
        }
        becomeReady()
    }

    fun recordingFailed(message: String) {
        if (jobId == null) return
        session.toasts.show(message, CapIcons.Warning, Toast.Style.Error)
        stop()
    }

    fun recordingCouldNotStart(message: String) {
        val jobId = jobId ?: return
        session.toasts.show(message, CapIcons.Warning, Toast.Style.Error)
        limitJob?.cancel()
        RecordingUploads.markActive(jobId, false)
        throwAway(jobId)
        becomeReady()
    }

    fun choose(mode: RecordMode) {
        if (
            mode == this.mode ||
                isRecording ||
                phase == RecordPhase.Finishing ||
                screen is ScreenRecordingState.Recording ||
                screen == ScreenRecordingState.Saving
        ) {
            return
        }
        stateVersion++
        this.mode = mode
        if (mode == RecordMode.SCREEN) {
            cameraRunning = false
            isFlipping = false
            send(RecorderCommand.Close)
            if (phase == RecordPhase.Ready || phase is RecordPhase.Unavailable) {
                phase = RecordPhase.Preparing
            }
        } else if (phase != RecordPhase.CameraDenied) {
            reopen()
        }
    }

    fun recordScreen() {
        if (mode != RecordMode.SCREEN || screen != ScreenRecordingState.Idle) return
        screenChannel.trySend(ScreenCommand.AskConsent)
    }

    fun stopScreen() {
        if (screen !is ScreenRecordingState.Recording) return
        screenChannel.trySend(ScreenCommand.Stop)
    }

    fun toggleScreenMicrophone() {
        if (!hasMicrophone || screen != ScreenRecordingState.Idle || cameraMicrophoneOn == null)
            return
        screenMicrophone = !screenMicrophone
        if (isRecording) send(RecorderCommand.SetMicrophone(screenMicrophone))
    }

    fun screenChanged(state: ScreenRecordingState) {
        // It may have been started outside Cap while the camera was the source here.
        if (state != ScreenRecordingState.Idle) choose(RecordMode.SCREEN)
        screen = state
    }

    fun zoomTo(ratio: Float) {
        val wanted = ratio.coerceIn(zoomRange)
        if (!cameraRunning || wanted == zoom) return
        zoom = wanted
        send(RecorderCommand.Zoom(wanted))
    }

    /** A point of the viewfinder, 0 to 1 each way, and the viewfinder's shape. */
    fun focusOn(x: Float, y: Float, width: Int, height: Int) {
        if (cameraRunning) send(RecorderCommand.Focus(x, y, width, height))
    }

    fun cameraRunning(running: Facing, zooms: ClosedFloatingPointRange<Float> = 1f..1f) {
        isFlipping = false
        if (!wantsCamera || mode != RecordMode.CAMERA) return
        if (running != facing || !cameraRunning) zoom = 1f
        zoomRange = zooms
        facing = running
        cameraRunning = true
        if (phase == RecordPhase.Preparing) phase = RecordPhase.Ready
    }

    fun cameraInterrupted() {
        cameraRunning = false
        isFlipping = false
        if (isRecording) {
            stop()
        } else if (phase == RecordPhase.Ready) {
            reopen()
        } else if (phase == RecordPhase.Preparing && wantsCamera && mode == RecordMode.CAMERA) {
            stateVersion++
            phase = RecordPhase.Unavailable("The camera disconnected.")
        }
    }

    fun cameraFailed(message: String) {
        cameraRunning = false
        if (isFlipping) {
            isFlipping = false
            if (wantsCamera) send(RecorderCommand.Open(facing))
            return
        }
        if (isRecording) {
            stop()
            return
        }
        if (phase == RecordPhase.Ready || phase == RecordPhase.Preparing) {
            phase = RecordPhase.Unavailable(message)
        }
    }

    private fun becomeReady() {
        stopping = false
        limitReached = false
        recordingRotation = null
        send(RecorderCommand.Rotate(rotation))
        if (cameraRunning) phase = RecordPhase.Ready else reopen()
    }

    private fun reopen() {
        phase = RecordPhase.Preparing
        if (wantsCamera && mode == RecordMode.CAMERA) send(RecorderCommand.Open(facing))
    }

    private fun throwAway(jobId: String) {
        this.jobId = null
        recordings.discard(jobId)?.let(coordinator::deleteCap)
    }

    private fun send(command: RecorderCommand) {
        channel.trySend(command)
    }

    companion object {
        val FREE_LIMIT: Duration = 300.seconds
        const val MINIMUM_DURATION = 1.0

        fun title(date: LocalDateTime): String =
            "Cap Recording " +
                DateTimeFormatter.ofLocalizedDateTime(FormatStyle.MEDIUM, FormatStyle.SHORT)
                    .format(date)
    }
}
