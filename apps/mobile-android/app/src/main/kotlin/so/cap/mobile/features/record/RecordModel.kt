package so.cap.mobile.features.record

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import java.time.LocalDateTime
import java.time.format.DateTimeFormatter
import java.time.format.FormatStyle
import kotlin.time.TimeMark
import kotlin.time.TimeSource
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.receiveAsFlow
import so.cap.kit.RecordingJob
import so.cap.kit.RecordingUploads
import so.cap.media.CameraCapture.Facing
import so.cap.mobile.R
import so.cap.mobile.app.RecordingCoordinator
import so.cap.mobile.app.SessionModel
import so.cap.mobile.app.Toast

sealed interface RecordPhase {
    data object Preparing : RecordPhase

    data object CameraDenied : RecordPhase

    data class Unavailable(val message: String) : RecordPhase

    data object Ready : RecordPhase

    data class Recording(val startedAt: TimeMark) : RecordPhase

    data object Finishing : RecordPhase
}

sealed interface RecorderCommand {
    data class Open(val facing: Facing) : RecorderCommand

    data object Flip : RecorderCommand

    data object Close : RecorderCommand

    data class Rotate(val degrees: Int) : RecorderCommand

    data class Start(val job: RecordingJob) : RecorderCommand

    data object Stop : RecorderCommand
}

class RecordModel(
    private val session: SessionModel,
    private val recordings: RecordingUploads,
    private val coordinator: RecordingCoordinator,
    private val folderId: String?,
    private val timeSource: TimeSource = TimeSource.Monotonic,
    private val now: () -> LocalDateTime = LocalDateTime::now,
) {
    private val channel = Channel<RecorderCommand>(Channel.UNLIMITED)

    val commands: Flow<RecorderCommand> = channel.receiveAsFlow()

    var phase: RecordPhase by mutableStateOf(RecordPhase.Preparing)
        private set

    var facing by mutableStateOf(Facing.FRONT)
        private set

    var hasMicrophone by mutableStateOf(false)
        private set

    var isFlipping by mutableStateOf(false)
        private set

    private var jobId: String? = null
    private var stopping = false
    private var wantsCamera = false
    private var cameraRunning = false
    private var rotation = 0
    private var recordingRotation: Int? = null

    val isRecording: Boolean
        get() = phase is RecordPhase.Recording

    fun prepare(cameraGranted: Boolean, microphoneGranted: Boolean) {
        wantsCamera = true
        val current = phase
        if (
            current != RecordPhase.Preparing &&
                current != RecordPhase.CameraDenied &&
                current !is RecordPhase.Unavailable
        ) {
            return
        }
        if (!cameraGranted) {
            phase = RecordPhase.CameraDenied
            return
        }
        hasMicrophone = microphoneGranted
        phase = RecordPhase.Preparing
        send(RecorderCommand.Open(facing))
    }

    fun teardown() {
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

    fun record() {
        if (phase != RecordPhase.Ready) return
        val landscape = rotation % 180 != 0
        val job =
            RecordingJob(
                userId = session.credentials.userId,
                title = title(now()),
                format =
                    RecordingJob.Format(
                        width = if (landscape) LONG_SIDE else SHORT_SIDE,
                        height = if (landscape) SHORT_SIDE else LONG_SIDE,
                        fps = FPS,
                    ),
                organizationId = session.organizationId,
                folderId = folderId,
                hasAudio = hasMicrophone,
            )
        jobId = job.id
        recordingRotation = rotation
        stopping = false
        RecordingUploads.markActive(job.id, true)
        recordings.begin(job)
        send(RecorderCommand.Start(job))
        phase = RecordPhase.Recording(timeSource.markNow())
    }

    fun stop() {
        if (!isRecording || stopping || jobId == null) return
        stopping = true
        phase = RecordPhase.Finishing
        send(RecorderCommand.Stop)
    }

    fun recordingFinished(result: Result<Double>) {
        val jobId = jobId ?: return
        if (phase != RecordPhase.Finishing) return
        val duration = result.getOrElse { recordings.job(jobId)?.recordedDuration ?: 0.0 }
        recordings.finish(jobId, duration)
        RecordingUploads.markActive(jobId, false)
        this.jobId = null
        coordinator.cameraRecordingStopped(jobId)
        becomeReady()
    }

    fun recordingFailed(message: String) {
        if (jobId == null) return
        session.toasts.show(message, R.drawable.ic_warning, Toast.Style.Error)
        stop()
    }

    fun recordingCouldNotStart(message: String) {
        val jobId = jobId ?: return
        session.toasts.show(message, R.drawable.ic_warning, Toast.Style.Error)
        RecordingUploads.markActive(jobId, false)
        throwAway(jobId)
        becomeReady()
    }

    fun cameraRunning(running: Facing) {
        isFlipping = false
        if (!wantsCamera) return
        facing = running
        cameraRunning = true
        if (phase == RecordPhase.Preparing) phase = RecordPhase.Ready
    }

    fun cameraFailed(message: String) {
        cameraRunning = false
        if (isFlipping) {
            isFlipping = false
            if (wantsCamera) send(RecorderCommand.Open(facing))
            return
        }
        if (phase == RecordPhase.Ready || phase == RecordPhase.Preparing) {
            phase = RecordPhase.Unavailable(message)
        }
    }

    private fun becomeReady() {
        stopping = false
        recordingRotation = null
        send(RecorderCommand.Rotate(rotation))
        if (cameraRunning) phase = RecordPhase.Ready else reopen()
    }

    private fun reopen() {
        phase = RecordPhase.Preparing
        if (wantsCamera) send(RecorderCommand.Open(facing))
    }

    private fun throwAway(jobId: String) {
        this.jobId = null
        recordings.discard(jobId)?.let(coordinator::deleteCap)
    }

    private fun send(command: RecorderCommand) {
        channel.trySend(command)
    }

    companion object {
        const val SHORT_SIDE = 1080
        const val LONG_SIDE = 1920
        const val FPS = 30

        fun title(date: LocalDateTime): String =
            "Cap Recording " +
                DateTimeFormatter.ofLocalizedDateTime(FormatStyle.MEDIUM, FormatStyle.SHORT)
                    .format(date)
    }
}
