package so.cap.mobile.features.record

import so.cap.kit.RecorderLaunchMode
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

data class RecorderSurfaceState(
    val status: RecorderSurfaceStatus,
    val mode: RecorderLaunchMode,
    val modeChosen: Boolean,
    val active: ActiveCapture?,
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
    starting: RecorderLaunchMode? = null,
): RecorderSurfaceState {
    val active = captures.firstOrNull { it != null }
    val mode =
        active?.mode ?: starting ?: recorderLaunchMode(chosenMode) ?: RecorderLaunchMode.INSTANT
    return RecorderSurfaceState(
        status =
            when {
                active?.paused == true -> RecorderSurfaceStatus.Paused
                active != null -> RecorderSurfaceStatus.Live
                starting != null -> RecorderSurfaceStatus.Starting
                else -> RecorderSurfaceStatus.Idle
            },
        mode = mode,
        modeChosen = recorderLaunchMode(chosenMode) != null,
        active = active,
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
