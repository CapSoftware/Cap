package so.cap.mobile.features.settings

import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.height
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.produceState
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import so.cap.media.VideoEncoderCapabilities
import so.cap.mobile.R
import so.cap.mobile.app.RecordingDefaults
import so.cap.mobile.app.SettingsPreferences
import so.cap.mobile.designsystem.CapIcons

@Composable
fun RecordingDefaultsScreen(settings: SettingsPreferences, onBack: () -> Unit) {
    val defaults by settings.recordingDefaults.collectAsState(initial = RecordingDefaults())
    val rates by
        produceState<Map<Int, Int?>?>(null) {
            value =
                withContext(Dispatchers.Default) {
                    RecordingDefaults.QUALITIES.associateWith { quality ->
                        VideoEncoderCapabilities.bestFrameRate(
                            width = quality,
                            height = quality * 16 / 9,
                            framesPerSecond = RecordingDefaults.FRAME_RATES.max(),
                        )
                    }
                }
        }
    SettingsPage(title = stringResource(R.string.recording_defaults_title), onBack = onBack) {
        RecordingChoices(
            defaults,
            rates,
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
            label = stringResource(R.string.settings_camera_on),
            detail = stringResource(R.string.recording_defaults_camera),
            icon = CapIcons.Camera,
            checked = defaults.cameraOn,
            onChange = settings::setRecordingCameraOn,
        )
        SettingsToggle(
            label = stringResource(R.string.settings_microphone_on),
            icon = CapIcons.Mic,
            checked = defaults.microphoneOn,
            onChange = settings::setRecordingMicrophoneOn,
        )
        QuietRecordingToggle(settings)
        Spacer(Modifier.height(12.dp))
        SettingsLabel(stringResource(R.string.show_taps_heading))
        ShowTapsGuide()
    }
}

@Composable
internal fun RecordingChoices(
    defaults: RecordingDefaults,
    rates: Map<Int, Int?>?,
    onQuality: (Int) -> Unit,
    onFrameRate: (Int) -> Unit,
) {
    val limit = rates?.get(defaults.quality)
    SettingsLabel(stringResource(R.string.settings_quality))
    SettingsChoices(
        options = RecordingDefaults.QUALITIES,
        selected = defaults.quality,
        label = { stringResource(R.string.recording_defaults_resolution, it) },
        enabled = { (rates?.get(it) ?: 0) >= RecordingDefaults.FRAME_RATES.min() },
        onSelect = onQuality,
    )
    if (rates != null && rates.values.any { (it ?: 0) < RecordingDefaults.FRAME_RATES.min() }) {
        Spacer(Modifier.height(10.dp))
        SettingsNote(stringResource(R.string.recording_defaults_unavailable))
    }
    Spacer(Modifier.height(12.dp))
    SettingsLabel(stringResource(R.string.settings_frames_a_second))
    SettingsChoices(
        options = RecordingDefaults.FRAME_RATES,
        selected =
            RecordingDefaults.FRAME_RATES.lastOrNull {
                it <= defaults.framesPerSecond && limit != null && it <= limit
            } ?: defaults.framesPerSecond,
        label = { it.toString() },
        enabled = { limit != null && it <= limit },
        onSelect = onFrameRate,
    )
    if (limit != null && limit < RecordingDefaults.FRAME_RATES.max()) {
        Spacer(Modifier.height(10.dp))
        SettingsNote(
            pluralStringResource(R.plurals.recording_defaults_frame_rate_limit, limit, limit)
        )
    }
    if (rates == null) SettingsLoading()
    Spacer(Modifier.height(12.dp))
}
