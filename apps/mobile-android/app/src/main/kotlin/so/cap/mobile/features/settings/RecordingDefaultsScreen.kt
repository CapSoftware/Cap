package so.cap.mobile.features.settings

import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.height
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import so.cap.mobile.R
import so.cap.mobile.app.RecordingDefaults
import so.cap.mobile.app.SettingsPreferences

@Composable
fun RecordingDefaultsScreen(settings: SettingsPreferences, onBack: () -> Unit) {
    val defaults by settings.recordingDefaults.collectAsState(initial = RecordingDefaults())
    SettingsPage(title = stringResource(R.string.recording_defaults_title), onBack = onBack) {
        RecordingChoices(
            defaults,
            settings::setRecordingQuality,
            settings::setRecordingFramesPerSecond,
        )
        SettingsLabel(stringResource(R.string.recording_defaults_countdown_label))
        SettingsChoices(
            options = RecordingDefaults.COUNTDOWNS,
            selected = defaults.countdownSeconds,
            label = { seconds ->
                if (seconds == 0) stringResource(R.string.settings_countdown_off)
                else stringResource(R.string.settings_countdown_seconds, seconds)
            },
            onSelect = settings::setRecordingCountdownSeconds,
        )
        Spacer(Modifier.height(12.dp))
        SettingsLabel(stringResource(R.string.recording_defaults_start))
        SettingsToggle(
            label = stringResource(R.string.settings_microphone_on),
            icon = R.drawable.ic_cap_mic,
            checked = defaults.microphoneOn,
            onChange = settings::setRecordingMicrophoneOn,
        )
    }
}

@Composable
internal fun RecordingChoices(
    defaults: RecordingDefaults,
    onQuality: (Int) -> Unit,
    onFrameRate: (Int) -> Unit,
) {
    SettingsLabel(stringResource(R.string.settings_quality))
    SettingsChoices(
        options = RecordingDefaults.QUALITIES,
        selected = defaults.quality,
        label = { stringResource(R.string.recording_defaults_resolution, it) },
        onSelect = onQuality,
    )
    Spacer(Modifier.height(12.dp))
    SettingsLabel(stringResource(R.string.settings_frames_a_second))
    SettingsChoices(
        options = RecordingDefaults.FRAME_RATES,
        selected = defaults.framesPerSecond,
        label = { it.toString() },
        onSelect = onFrameRate,
    )
    Spacer(Modifier.height(12.dp))
}
