package so.cap.mobile.app

import kotlin.math.roundToInt
import kotlin.time.Duration.Companion.milliseconds
import kotlin.time.Duration.Companion.seconds
import kotlin.time.TimeMark
import kotlin.time.TimeSource
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.launch
import so.cap.kit.CapId
import so.cap.kit.RecordingCut

enum class LiveKind {
    Video,
    Image,
    Loom,
    Recording,
}

enum class LivePhase {
    Preparing,
    Waiting,
    Uploading,
    Importing,
    Finishing,
    Done,
    Failed,
}

class LiveState(
    val phase: LivePhase,
    fraction: Double = 0.0,
    val message: String? = null,
    val capId: String? = null,
    val shareUrl: String? = null,
    val linkCopied: Boolean = false,
    val artKey: String? = capId,
) {
    val fraction = fraction.coerceIn(0.0, 1.0)

    val percent: Int
        get() = (fraction * 100).roundToInt()

    val isActive: Boolean
        get() = phase != LivePhase.Done && phase != LivePhase.Failed
}

object LiveCopy {
    fun line(kind: LiveKind, state: LiveState, stale: Boolean): String {
        val copied = state.linkCopied && kind != LiveKind.Loom
        val progress =
            when (state.phase) {
                LivePhase.Preparing -> "Getting ready"
                LivePhase.Waiting -> "Waiting for a connection"
                LivePhase.Uploading ->
                    if (stale) "Uploading in the background" else "${state.percent}% uploaded"
                LivePhase.Importing ->
                    if (stale) "Importing from Loom in the background"
                    else "${state.percent}% imported from Loom"
                LivePhase.Finishing -> "Finishing up"
                LivePhase.Done -> return if (copied) "Link copied" else "Ready to share"
                LivePhase.Failed -> return state.message ?: "Upload failed"
            }
        return if (copied) "$progress, link copied" else progress
    }
}

fun capLink(id: CapId): String = "cap://s/${id.rawValue}"

object RecordingCopy {
    fun title(withCamera: Boolean, stopping: Boolean): String =
        when {
            stopping -> "Saving your recording"
            withCamera -> "Recording screen and camera"
            else -> "Recording your screen"
        }

    fun detail(
        stopping: Boolean,
        studio: Boolean = false,
        paused: Boolean = false,
        clock: String? = null,
        refused: Boolean = false,
    ): String? =
        when {
            stopping -> null
            paused && clock != null -> "Paused at $clock. Nothing is being recorded."
            paused -> "Paused. Nothing is being recorded."
            studio -> "Ready to edit when you stop"
            refused -> "Cap couldn't take the upload. It's kept on this phone."
            else -> "Your link is ready when you stop"
        }
}

class RecordingUploadUpdate(
    val jobId: String,
    val capId: String?,
    val title: String,
    val state: LiveState?,
    val canRetry: Boolean = true,
    val cut: RecordingCut? = null,
    val seconds: Double = 0.0,
)

fun interface RecordingUploadFeed {
    fun updates(): Flow<RecordingUploadUpdate>
}

class LiveUpdate(
    private val scope: CoroutineScope,
    private val timeSource: TimeSource = TimeSource.Monotonic,
    private val show: suspend (state: LiveState, stale: Boolean) -> Unit,
) {
    private var lastFraction = 0.0
    private var lastShown: TimeMark? = null
    private var staleness: Job? = null

    suspend fun update(state: LiveState, force: Boolean = false) {
        val previous = lastShown
        if (
            !force &&
                state.phase == LivePhase.Uploading &&
                previous != null &&
                previous.elapsedNow() <
                    if (state.fraction - lastFraction < MIN_STEP) MIN_INTERVAL else MIN_GAP
        ) {
            return
        }
        lastFraction = state.fraction
        lastShown = timeSource.markNow()
        staleness?.cancel()
        show(state, false)
        if (state.phase == LivePhase.Uploading || state.phase == LivePhase.Importing) {
            staleness = scope.launch {
                delay(STALE_AFTER)
                show(state, true)
            }
        }
    }

    fun stop() {
        staleness?.cancel()
    }

    companion object {
        const val MIN_STEP = 0.02
        val MIN_INTERVAL = 2.seconds

        // Android drops an app's updates when it sends more than five a second, also the last one.
        val MIN_GAP = 500.milliseconds
        val STALE_AFTER = 45.seconds
    }
}
