package so.cap.mobile.app

import kotlin.math.roundToInt
import kotlin.time.Duration.Companion.seconds
import kotlin.time.TimeMark
import kotlin.time.TimeSource
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.launch
import so.cap.kit.CapId

enum class LiveKind {
    Video,
    Image,
    Loom,
    Recording,
}

enum class LivePhase {
    Preparing,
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
) {
    val fraction = fraction.coerceIn(0.0, 1.0)

    val percent: Int
        get() = (fraction * 100).roundToInt()

    val isActive: Boolean
        get() = phase != LivePhase.Done && phase != LivePhase.Failed
}

object LiveCopy {
    fun verb(kind: LiveKind): String =
        when (kind) {
            LiveKind.Video -> "Uploading"
            LiveKind.Image -> "Uploading photo"
            LiveKind.Loom -> "Importing from Loom"
            LiveKind.Recording -> "Uploading recording"
        }

    fun status(kind: LiveKind, state: LiveState, stale: Boolean): String =
        when (state.phase) {
            LivePhase.Preparing -> "Getting ready"
            LivePhase.Uploading,
            LivePhase.Importing ->
                if (stale) "${verb(kind)} in the background"
                else "${verb(kind)} · ${state.percent}%"
            LivePhase.Finishing -> "Finishing up"
            LivePhase.Done -> "Ready to share"
            LivePhase.Failed -> state.message ?: "Upload failed"
        }

    fun headline(title: String, state: LiveState): String =
        when (state.phase) {
            LivePhase.Uploading,
            LivePhase.Importing -> "${state.percent}%"
            else -> title
        }

    fun body(title: String, kind: LiveKind, state: LiveState, stale: Boolean): String {
        val moving = state.phase == LivePhase.Uploading || state.phase == LivePhase.Importing
        if (!moving) return status(kind, state, stale)
        val name = title.ifEmpty { "Cap" }
        val doing = if (kind == LiveKind.Loom) "Importing $name from Loom" else "Uploading $name"
        return when {
            stale -> "$doing in the background."
            state.linkCopied && kind != LiveKind.Loom -> "$doing. The link is already copied."
            else -> "$doing."
        }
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

    fun detail(stopping: Boolean, studio: Boolean = false, paused: Boolean = false): String =
        when {
            stopping -> "Saving your recording"
            paused -> "Paused. Nothing is being recorded."
            else -> "Recording your screen. Stop here or from the pill."
        }
}

class RecordingUploadUpdate(val capId: String, val title: String, val state: LiveState?)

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
                state.fraction - lastFraction < MIN_STEP &&
                previous.elapsedNow() < MIN_INTERVAL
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
        val STALE_AFTER = 45.seconds
    }
}
