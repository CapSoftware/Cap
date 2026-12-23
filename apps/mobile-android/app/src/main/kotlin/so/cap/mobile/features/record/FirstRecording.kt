package so.cap.mobile.features.record

import androidx.annotation.StringRes
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import so.cap.mobile.R
import so.cap.mobile.app.FirstRunPreferences

/** The dial's own caption walks someone through their first recording. After that it never does. */
internal enum class FirstRecording(@StringRes val caption: Int) {
    Ready(R.string.first_recording_ready),
    Rolling(R.string.first_recording_rolling),
    Enough(R.string.first_recording_enough),
}

private const val ENOUGH_SECONDS = 10

internal fun firstRecording(first: Boolean, phase: RecorderVisualPhase, seconds: Long) =
    when {
        !first -> null
        phase == RecorderVisualPhase.Idle -> FirstRecording.Ready
        phase != RecorderVisualPhase.Live -> null
        seconds < ENOUGH_SECONDS -> FirstRecording.Rolling
        else -> FirstRecording.Enough
    }

@Composable
internal fun rememberFirstRecording(
    firstRun: FirstRunPreferences,
    phase: RecorderVisualPhase,
    clock: DialClock,
): FirstRecording? {
    var first by remember { mutableStateOf(!firstRun.hasRecorded()) }
    if (!first) return null
    LaunchedEffect(phase) {
        if (phase == RecorderVisualPhase.Saving || phase == RecorderVisualPhase.After) first = false
    }
    val seconds by rememberDialSeconds(clock)
    return firstRecording(first, phase, seconds)
}
