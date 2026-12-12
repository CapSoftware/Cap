package so.cap.mobile.features.settings

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.selection.selectable
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.produceState
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import so.cap.media.VideoEncoderCapabilities
import so.cap.mobile.R
import so.cap.mobile.app.RecordingDefaults
import so.cap.mobile.app.SettingsPreferences
import so.cap.mobile.designsystem.CapHairline
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType

@Composable
fun RecordingDefaultsScreen(settings: SettingsPreferences, onBack: () -> Unit) {
    val defaults by settings.recordingDefaults.collectAsState(initial = RecordingDefaults())
    val sustainedFrameRate by
        produceState<Int?>(null, defaults.quality, defaults.framesPerSecond) {
            value =
                withContext(Dispatchers.Default) {
                    VideoEncoderCapabilities.bestFrameRate(
                        width = defaults.quality,
                        height = defaults.quality * 16 / 9,
                        framesPerSecond = defaults.framesPerSecond,
                    )
                }
        }
    val frameRateLimit = sustainedFrameRate?.takeIf { it < defaults.framesPerSecond }
    val frameRateDetail =
        if (frameRateLimit != null) {
            pluralStringResource(
                R.plurals.recording_defaults_frame_rate_limit,
                frameRateLimit,
                frameRateLimit,
            )
        } else {
            null
        }
    DesignedSettingsPage(
        title = stringResource(R.string.recording_defaults_title),
        description = stringResource(R.string.recording_defaults_subtitle),
        onBack = onBack,
    ) {
        NumberPickerSection(
            label = stringResource(R.string.settings_quality),
            values = RecordingDefaults.QUALITIES,
            selected = defaults.quality,
            onSelected = settings::setRecordingQuality,
        )
        NumberPickerSection(
            label = stringResource(R.string.settings_frames_a_second),
            values = RecordingDefaults.FRAME_RATES,
            selected = defaults.framesPerSecond,
            onSelected = settings::setRecordingFramesPerSecond,
            detail = frameRateDetail,
        )
        NumberPickerSection(
            label = stringResource(R.string.recording_defaults_countdown_label),
            values = RecordingDefaults.COUNTDOWNS,
            selected = defaults.countdownSeconds,
            onSelected = settings::setRecordingCountdownSeconds,
            spacing = 30.dp,
        )
        SettingsDetailSwitchLine(
            label = stringResource(R.string.recording_defaults_camera),
            checked = defaults.cameraOn,
            onCheckedChange = settings::setRecordingCameraOn,
            bottomHairline = false,
        )
        SettingsDetailSwitchLine(
            label = stringResource(R.string.recording_defaults_microphone),
            checked = defaults.microphoneOn,
            onCheckedChange = settings::setRecordingMicrophoneOn,
        )
    }
}

@Composable
private fun NumberPickerSection(
    label: String,
    values: List<Int>,
    selected: Int,
    onSelected: (Int) -> Unit,
    detail: String? = null,
    spacing: androidx.compose.ui.unit.Dp = 22.dp,
) {
    Column(Modifier.padding(bottom = 18.dp)) {
        CapHairline()
        Text(
            text = label,
            modifier = Modifier.padding(top = 16.dp, bottom = 8.dp),
            color = CapTheme.colors.textSecondary,
            style = CapType.body,
        )
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.spacedBy(spacing),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            values.forEach { value ->
                val isSelected = value == selected
                Text(
                    text = value.toString(),
                    modifier =
                        Modifier.selectable(
                            selected = isSelected,
                            onClick = { onSelected(value) },
                            role = Role.RadioButton,
                        ),
                    color =
                        if (isSelected) MaterialTheme.colorScheme.onSurface
                        else CapTheme.colors.switchOffTrack,
                    style =
                        CapType.pickerNumber.copy(
                            fontWeight =
                                if (isSelected) FontWeight.SemiBold else FontWeight.SemiBold
                        ),
                )
            }
        }
        if (detail != null) {
            Text(
                text = detail,
                modifier = Modifier.padding(top = 8.dp),
                color = CapTheme.colors.textSecondary,
                style = CapType.small,
            )
        }
    }
}
