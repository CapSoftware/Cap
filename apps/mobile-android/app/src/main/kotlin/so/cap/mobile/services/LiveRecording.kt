package so.cap.mobile.services

import android.content.res.Resources
import androidx.annotation.StringRes
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import so.cap.kit.CapFormat
import so.cap.kit.RecordedTime
import so.cap.kit.RecordingCut
import so.cap.kit.RecordingTransfer
import so.cap.media.CaptureClock
import so.cap.mobile.R

enum class RecordingKind {
    INSTANT,
    STUDIO,
    CAMERA,
}

enum class RecordingStage {
    COUNTING,
    RECORDING,
    PAUSED,
    SAVING,
}

enum class MicrophoneStatus {
    OFF,
    ON,
    MUTED,
    TAKEN_BY_ANOTHER_APP,
    UNAVAILABLE,
}

sealed interface RecordingLink {
    data object StaysOnPhone : RecordingLink

    data object Creating : RecordingLink

    data class Live(val capId: String, val url: String) : RecordingLink
}

data class SpaceLeft(val bytes: Long, val seconds: Long, val low: Boolean)

enum class RecordingBlocker(@StringRes val message: Int) {
    SIGNED_OUT(R.string.recording_blocked_signed_out),
    ALREADY_RECORDING(R.string.recording_blocked_busy),
    NO_SPACE(R.string.recording_blocked_space),
    CAPTURE_NOT_ALLOWED(R.string.recording_blocked_policy),
    NO_ENCODER(R.string.recording_blocked_encoder),
    CONSENT_LOST(R.string.recording_blocked_consent),
}

enum class RecordingEnd(@StringRes val message: Int?, val cut: RecordingCut? = null) {
    STOPPED(null),
    PHONE_LOCKED(R.string.recording_ended_locked, RecordingCut.PHONE_LOCKED),
    CAPTURE_REVOKED(R.string.recording_ended_revoked),
    TIME_LIMIT(R.string.recording_ended_limit, RecordingCut.TIME_LIMIT),
    NO_SPACE(R.string.recording_ended_space, RecordingCut.NO_SPACE),
    ENCODER_FAILED(R.string.recording_ended_encoder, RecordingCut.ENCODER_FAILED),
    WRITE_FAILED(R.string.recording_ended_write, RecordingCut.WRITE_FAILED),
}

/** Says what happened and how much there is, once it's known that the recording was kept. */
fun RecordingCut.message(resources: Resources, seconds: Double): String =
    resources.getString(
        when (this) {
            RecordingCut.NO_SPACE -> R.string.recording_cut_space
            RecordingCut.TIME_LIMIT -> R.string.recording_cut_limit
            RecordingCut.PHONE_LOCKED -> R.string.recording_cut_locked
            RecordingCut.ENCODER_FAILED -> R.string.recording_cut_encoder
            RecordingCut.WRITE_FAILED -> R.string.recording_cut_write
            RecordingCut.CAP_CLOSED -> R.string.recording_cut_closed
        },
        CapFormat.timestamp(seconds),
    )

data class EndedRecording(val kind: RecordingKind, val end: RecordingEnd, val kept: Boolean)

@Stable
class LiveRecording internal constructor(val kind: RecordingKind) {
    var stage by mutableStateOf(RecordingStage.COUNTING)
        internal set

    var recordingAt by mutableLongStateOf(0L)
        internal set

    var microphone by mutableStateOf(MicrophoneStatus.OFF)
        internal set

    /** The sound of the apps on screen is being recorded, in place of the microphone. */
    var appSound by mutableStateOf(false)
        internal set

    var level by mutableFloatStateOf(0f)
        internal set

    var link: RecordingLink by
        mutableStateOf(
            if (kind == RecordingKind.STUDIO) RecordingLink.StaysOnPhone else RecordingLink.Creating
        )
        internal set

    var transfer by mutableStateOf(RecordingTransfer())
        internal set

    var space: SpaceLeft? by mutableStateOf(null)
        internal set

    var limitMillis: Long? by mutableStateOf(null)
        internal set

    var quieted by mutableStateOf(false)
        internal set

    var rolling by mutableStateOf(false)
        internal set

    private val time = RecordedTime()

    fun elapsedMillis(): Long =
        synchronized(time) { time.elapsedNanos(CaptureClock.nowNs()) } / 1_000_000

    internal fun started(originUs: Long) {
        synchronized(time) { time.start(originUs * 1_000) }
        rolling = true
    }

    internal fun paused(atUs: Long) {
        synchronized(time) { time.pause(atUs * 1_000) }
        stage = RecordingStage.PAUSED
    }

    internal fun resumed(atUs: Long) {
        synchronized(time) { time.resume(atUs * 1_000) }
        stage = RecordingStage.RECORDING
    }
}

object LiveRecordings {
    private val live = MutableStateFlow<LiveRecording?>(null)
    private val last = MutableStateFlow<EndedRecording?>(null)
    private val refused = MutableStateFlow<RecordingBlocker?>(null)

    val current: StateFlow<LiveRecording?> = live.asStateFlow()

    val ended: StateFlow<EndedRecording?> = last.asStateFlow()

    val blocked: StateFlow<RecordingBlocker?> = refused.asStateFlow()

    internal fun begin(kind: RecordingKind): LiveRecording =
        LiveRecording(kind).also {
            refused.value = null
            last.value = null
            live.value = it
        }

    internal fun end(recording: LiveRecording, end: RecordingEnd, kept: Boolean) {
        if (live.compareAndSet(recording, null)) {
            last.value = EndedRecording(recording.kind, end, kept)
        }
    }

    internal fun drop(recording: LiveRecording) {
        live.compareAndSet(recording, null)
    }

    internal fun refuse(recording: LiveRecording, blocker: RecordingBlocker) {
        if (live.compareAndSet(recording, null)) refused.value = blocker
    }

    fun seen() {
        last.value = null
        refused.value = null
    }
}
