package so.cap.mobile.features.settings

import android.content.Context
import android.content.Intent
import android.provider.Settings
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalWindowInfo
import androidx.compose.ui.res.stringResource
import androidx.lifecycle.compose.LifecycleResumeEffect
import kotlin.math.abs
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import so.cap.kit.BubbleSpot
import so.cap.kit.OverlaySide
import so.cap.media.ScreenSize
import so.cap.media.VideoEncoderCapabilities
import so.cap.mobile.R
import so.cap.mobile.app.CapturePreferences
import so.cap.mobile.app.RecordingDefaults
import so.cap.mobile.app.SessionModel
import so.cap.mobile.app.SettingsPreferences

@Composable
fun RecordingDefaultsScreen(
    settings: SettingsPreferences,
    capture: CapturePreferences,
    session: SessionModel,
    onBack: (() -> Unit)?,
) {
    val scope = rememberCoroutineScope()
    val stored: RecordingDefaults? by settings.recordingDefaults.collectAsState(initial = null)
    var spot by remember { mutableStateOf<BubbleSpot?>(null) }
    LifecycleResumeEffect(capture) {
        scope.launch { spot = capture.bubble() }
        onPauseOrDispose {}
    }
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
    val window = LocalWindowInfo.current.containerSize
    val screen = ScreenSize(window.width.coerceAtLeast(2), window.height.coerceAtLeast(2))
    val place = { next: BubbleSpot ->
        spot = next
        scope.launch { capture.setBubble(next) }
        Unit
    }
    SettingsPage(stringResource(R.string.settings_recording), onBack) {
        val defaults = stored ?: return@SettingsPage
        val user = session.bootstrap?.user
        RecordingPreview(
            defaults = defaults,
            framesPerSecond = defaults.framesPerSecond,
            spot = spot,
            person = PreviewPerson(user?.displayName.orEmpty(), user?.imageUrl),
            screen = screen,
            onSpot = place,
        )
        SettingsGroup(stringResource(R.string.recording_group_picture)) {
            RecordingChoices(
                defaults,
                rates,
                { screenBytesPerMinute(screen, it, defaults.framesPerSecond) },
                settings::setRecordingQuality,
                settings::setRecordingFramesPerSecond,
            )
            SettingsChoice(
                title = stringResource(R.string.recording_countdown),
                options = RecordingDefaults.COUNTDOWNS,
                selected = defaults.countdownSeconds,
                label = { seconds ->
                    if (seconds == 0) stringResource(R.string.recording_countdown_off)
                    else stringResource(R.string.recording_countdown_seconds, seconds)
                },
                onSelect = settings::setRecordingCountdownSeconds,
            )
        }
        SettingsGroup(stringResource(R.string.recording_group_camera)) {
            SettingsSwitch(
                title = stringResource(R.string.recording_microphone),
                checked = defaults.microphoneOn,
                onChange = settings::setRecordingMicrophoneOn,
            )
            SettingsSwitch(
                title = stringResource(R.string.recording_camera),
                detail = stringResource(R.string.recording_camera_detail),
                checked = defaults.cameraOn,
                onChange = settings::setRecordingCameraOn,
            )
            CameraChoices(spot ?: BubbleSpot.DEFAULT, defaults.cameraOn && spot != null, place)
        }
        SettingsGroup(
            stringResource(R.string.recording_group_during),
            note = stringResource(R.string.recording_screen_off),
        ) {
            ShowTaps()
        }
        SettingsGroup(stringResource(R.string.recording_group_saved)) {
            SettingsRow(
                stringResource(R.string.recording_goes_instant),
                value = stringResource(R.string.recording_goes_instant_value),
            )
            SettingsRow(
                stringResource(R.string.recording_goes_studio),
                value = stringResource(R.string.recording_goes_studio_value),
            )
            SettingsRow(
                stringResource(R.string.recording_goes_copies),
                value = stringResource(R.string.recording_goes_copies_value),
            )
        }
    }
}

@Composable
internal fun RecordingChoices(
    defaults: RecordingDefaults,
    rates: Map<Int, Int?>?,
    bytesPerMinute: (Int) -> Long,
    onQuality: (Int) -> Unit,
    onFrameRate: (Int) -> Unit,
) {
    val limit = rates?.get(defaults.quality)
    val slowest = RecordingDefaults.FRAME_RATES.min()
    SettingsChoice(
        title = stringResource(R.string.recording_quality),
        options = RecordingDefaults.QUALITIES,
        selected = defaults.quality,
        label = { stringResource(R.string.recording_resolution, it) },
        detail = {
            if (rates == null || (rates[it] ?: 0) >= slowest)
                stringResource(R.string.recording_size, fileSize(bytesPerMinute(it)))
            else stringResource(R.string.recording_not_on_phone)
        },
        enabled = { (rates?.get(it) ?: 0) >= slowest },
        onSelect = onQuality,
    )
    SettingsChoice(
        title = stringResource(R.string.recording_frame_rate),
        options = RecordingDefaults.FRAME_RATES,
        selected =
            RecordingDefaults.FRAME_RATES.lastOrNull {
                it <= defaults.framesPerSecond && limit != null && it <= limit
            } ?: defaults.framesPerSecond,
        label = { stringResource(R.string.recording_frame_rate_value, it) },
        detail = {
            if (limit != null && it > limit)
                stringResource(R.string.recording_not_at_quality, defaults.quality)
            else null
        },
        enabled = { limit != null && it <= limit },
        onSelect = onFrameRate,
    )
}

private enum class CameraSize(val points: Double, val label: Int) {
    Small(84.0, R.string.recording_camera_small),
    Medium(BubbleSpot.DEFAULT.size, R.string.recording_camera_medium),
    Large(168.0, R.string.recording_camera_large),
}

@Composable
private fun CameraChoices(spot: BubbleSpot, enabled: Boolean, onSpot: (BubbleSpot) -> Unit) {
    SettingsChoice(
        title = stringResource(R.string.recording_camera_side),
        options = OverlaySide.entries,
        selected = spot.side,
        label = {
            stringResource(
                if (it == OverlaySide.LEFT) R.string.recording_camera_left
                else R.string.recording_camera_right
            )
        },
        rowEnabled = enabled,
        onSelect = { onSpot(spot.copy(side = it)) },
    )
    SettingsChoice(
        title = stringResource(R.string.recording_camera_size),
        options = CameraSize.entries,
        selected = CameraSize.entries.minBy { abs(it.points - spot.size) },
        label = { stringResource(it.label) },
        rowEnabled = enabled,
        onSelect = { onSpot(spot.copy(size = it.points)) },
    )
}

@Composable
private fun ShowTaps() {
    val context = LocalContext.current
    var shown by remember { mutableStateOf(showsTaps(context)) }
    var unlocked by remember { mutableStateOf(developerOptions(context)) }
    LifecycleResumeEffect(Unit) {
        shown = showsTaps(context)
        unlocked = developerOptions(context)
        onPauseOrDispose {}
    }
    SettingsRow(
        title = stringResource(R.string.recording_show_taps),
        detail =
            stringResource(
                if (unlocked) R.string.recording_show_taps_detail
                else R.string.recording_show_taps_locked
            ),
        value =
            shown?.let { stringResource(if (it) R.string.settings_on else R.string.settings_off) },
        leavesApp = true,
    ) {
        openSystemSettings(context) {
            it.startActivity(
                Intent(
                    if (unlocked) Settings.ACTION_APPLICATION_DEVELOPMENT_SETTINGS
                    else Settings.ACTION_DEVICE_INFO_SETTINGS
                )
            )
        }
    }
}

private fun showsTaps(context: Context): Boolean? =
    try {
        Settings.System.getInt(context.contentResolver, "show_touches", 0) == 1
    } catch (_: SecurityException) {
        null
    }

private fun developerOptions(context: Context): Boolean =
    Settings.Global.getInt(
        context.contentResolver,
        Settings.Global.DEVELOPMENT_SETTINGS_ENABLED,
        0,
    ) == 1
