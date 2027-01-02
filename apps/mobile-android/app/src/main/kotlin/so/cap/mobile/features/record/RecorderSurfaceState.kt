package so.cap.mobile.features.record

import so.cap.kit.RecorderLaunchMode
import so.cap.mobile.services.RecordingCountdown
import so.cap.mobile.services.ScreenRecordingState
import so.cap.mobile.services.StudioRecordingState
import so.cap.mobile.services.TimedRecordingState

enum class RecorderSurfaceStatus {
    Idle,
    Starting,
    Live,
    Paused,
}

data class ActiveCapture(
    val mode: RecorderLaunchMode,
    val paused: Boolean,
    val elapsedMillis: Long,
    val measuredAtMillis: Long,
) {
    fun elapsedNow(nowMillis: Long): Long =
        if (paused) elapsedMillis
        else elapsedMillis + (nowMillis - measuredAtMillis).coerceAtLeast(0)
}

/** A recording that starts at [atMillis]. [floats] when the countdown stands over every app. */
data class RecorderStart(
    val mode: RecorderLaunchMode,
    val atMillis: Long,
    val floats: Boolean = false,
) {
    /** Null from the moment a recording's first picture could still show the countdown. */
    fun secondsLeft(nowMillis: Long): Int? {
        val left = atMillis - nowMillis
        return if (left > CLEAR_MILLIS) ((left + 999) / 1000).toInt() else null
    }

    fun untilNextSecond(nowMillis: Long): Long {
        val second = ((secondsLeft(nowMillis) ?: return 0) - 1) * 1000L
        return atMillis - nowMillis - maxOf(second, CLEAR_MILLIS)
    }

    private companion object {
        val CLEAR_MILLIS = RecordingCountdown.OVERLAY_LEAD.inWholeMilliseconds
    }
}

data class RecorderSurfaceState(
    val status: RecorderSurfaceStatus,
    val mode: RecorderLaunchMode,
    val active: ActiveCapture?,
    val start: RecorderStart? = null,
) {
    fun elapsedMillis(nowMillis: Long): Long = active?.elapsedNow(nowMillis) ?: 0L

    internal fun blocksShare(screen: ScreenRecordingState, studio: StudioRecordingState): Boolean =
        active != null ||
            screen is ScreenRecordingState.Counting ||
            screen is ScreenRecordingState.Recording ||
            studio is StudioRecordingState.Counting ||
            studio is StudioRecordingState.Recording
}

fun recorderLaunchMode(value: String?): RecorderLaunchMode? = value?.let { raw ->
    RecorderLaunchMode.entries.firstOrNull { it.name == raw }
}

fun recorderSurfaceState(
    captures: List<ActiveCapture?>,
    chosenMode: String?,
    start: RecorderStart? = null,
): RecorderSurfaceState {
    val active = captures.firstOrNull { it != null }
    val mode =
        active?.mode ?: start?.mode ?: recorderLaunchMode(chosenMode) ?: RecorderLaunchMode.INSTANT
    return RecorderSurfaceState(
        status =
            when {
                active?.paused == true -> RecorderSurfaceStatus.Paused
                active != null -> RecorderSurfaceStatus.Live
                start != null -> RecorderSurfaceStatus.Starting
                else -> RecorderSurfaceStatus.Idle
            },
        mode = mode,
        active = active,
        start = start.takeIf { active == null },
    )
}

fun ActiveCapture.refreshElapsed(nowMillis: Long): ActiveCapture =
    copy(elapsedMillis = elapsedNow(nowMillis), measuredAtMillis = nowMillis)

fun timedActiveCapture(
    state: Any?,
    mode: RecorderLaunchMode,
    nowMillis: Long,
): ActiveCapture? =
    (state as? TimedRecordingState)?.let {
        ActiveCapture(
            mode = mode,
            paused = it.paused,
            elapsedMillis = it.elapsed(nowMillis),
            measuredAtMillis = nowMillis,
        )
    }

fun RecordPhase.activeCapture(nowMillis: Long): ActiveCapture? =
    when (this) {
        is RecordPhase.Recording ->
            ActiveCapture(
                mode = RecorderLaunchMode.INSTANT,
                paused = paused,
                elapsedMillis = elapsedNow().inWholeMilliseconds,
                measuredAtMillis = nowMillis,
            )
        else -> null
    }
