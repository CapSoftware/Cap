package so.cap.mobile.features.settings

import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.platform.LocalWindowInfo
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.lifecycle.compose.LifecycleStartEffect
import kotlin.math.abs
import kotlinx.coroutines.launch
import so.cap.kit.BubbleSpot
import so.cap.kit.OverlaySide
import so.cap.media.ScreenSize
import so.cap.mobile.R
import so.cap.mobile.app.CapturePreferences
import so.cap.mobile.app.ContentMark
import so.cap.mobile.app.PhoneStorage
import so.cap.mobile.app.RecordingDefaults
import so.cap.mobile.app.SessionModel
import so.cap.mobile.app.SettingsPreferences
import so.cap.mobile.features.record.rememberLatestCap

@Composable
fun RecordingDefaultsScreen(
    settings: SettingsPreferences,
    capture: CapturePreferences,
    storage: PhoneStorage,
    session: SessionModel,
    onBack: (() -> Unit)?,
) {
    val scope = rememberCoroutineScope()
    val stored: RecordingDefaults? by settings.recordingDefaults.collectAsState(initial = null)
    var bubble by remember { mutableStateOf<CameraLook?>(null) }
    LifecycleStartEffect(capture) {
        scope.launch { bubble = CameraLook(capture.bubble(), capture.bubbleRound()) }
        onStopOrDispose {}
    }
    val use by storage.latest.collectAsState()
    LaunchedEffect(storage) { if (storage.latest.value == null) storage.measure() }
    val latest = rememberLatestCap(session)
    val known by PhoneFrameRates.byQuality.collectAsState()
    LaunchedEffect(Unit) { PhoneFrameRates.load() }
    val window = LocalWindowInfo.current.containerSize
    val screen = ScreenSize(window.width.coerceAtLeast(2), window.height.coerceAtLeast(2))
    val place = { next: CameraLook ->
        bubble = next
        scope.launch { capture.setBubble(next.spot, next.round) }
        Unit
    }
    SettingsPage(stringResource(R.string.settings_recording), onBack) {
        val defaults = stored ?: return@SettingsPage
        val rates = known ?: return@SettingsPage
        val user = session.bootstrap?.user
        ContentMark("settings-recording")
        RecordingPreview(
            defaults = defaults,
            framesPerSecond = shownFrameRate(defaults, rates),
            camera = bubble,
            person = PreviewPerson(user?.displayName.orEmpty(), user?.imageUrl),
            screen = screen,
            picture = use?.let { PreviewPicture(it.lastPicture, latest) },
            onCamera = place,
        )
        SettingsGroup(title = stringResource(R.string.recording_group_picture)) {
            RecordingChoices(
                defaults,
                rates,
                {
                    val rate = shownFrameRate(defaults.copy(quality = it), rates)
                    RecordingSize(screen, it, rate).instantBytesPerMinute
                },
                settings::setRecordingQuality,
                settings::setRecordingFramesPerSecond,
            )
            SettingsChoice(
                title = stringResource(R.string.recording_countdown),
                options = RecordingDefaults.COUNTDOWNS,
                selected = defaults.countdownSeconds,
                label = { seconds ->
                    if (seconds == 0) stringResource(R.string.recording_countdown_off)
                    else
                        pluralStringResource(
                            R.plurals.recording_countdown_seconds,
                            seconds,
                            seconds,
                        )
                },
                onSelect = settings::setRecordingCountdownSeconds,
            )
        }
        SettingsGroup(
            title = stringResource(R.string.recording_group_camera),
            note = stringResource(R.string.recording_camera_drag),
        ) {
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
            CameraChoices(
                bubble ?: CameraLook(BubbleSpot.DEFAULT, round = true),
                defaults.cameraOn && bubble != null,
                place,
            )
        }
        SettingsGroup(
            title = stringResource(R.string.recording_group_during),
            note = stringResource(R.string.recording_screen_off),
        ) {
            QuietWhileRecording(settings)
            ShowTaps()
        }
        RecordFromAnywhere()
        SettingsGroup(title = stringResource(R.string.recording_group_saved)) {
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
    rates: Map<Int, Int?>,
    bytesPerMinute: (Int) -> Long,
    onQuality: (Int) -> Unit,
    onFrameRate: (Int) -> Unit,
) {
    val limit = rates[defaults.quality]
    val slowest = RecordingDefaults.FRAME_RATES.min()
    SettingsChoice(
        title = stringResource(R.string.recording_quality),
        options = RecordingDefaults.QUALITIES,
        selected = defaults.quality,
        label = { stringResource(R.string.recording_resolution, it) },
        detail = {
            if ((rates[it] ?: 0) >= slowest)
                stringResource(R.string.recording_size, fileSize(bytesPerMinute(it)))
            else stringResource(R.string.recording_not_on_phone)
        },
        enabled = { (rates[it] ?: 0) >= slowest },
        onSelect = onQuality,
    )
    SettingsChoice(
        title = stringResource(R.string.recording_frame_rate),
        options = RecordingDefaults.FRAME_RATES,
        selected = shownFrameRate(defaults, rates),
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

private fun shownFrameRate(defaults: RecordingDefaults, rates: Map<Int, Int?>): Int {
    val limit = rates[defaults.quality] ?: return defaults.framesPerSecond
    return RecordingDefaults.FRAME_RATES.lastOrNull {
        it <= defaults.framesPerSecond && it <= limit
    } ?: defaults.framesPerSecond
}

private enum class CameraSize(val points: Double, val label: Int) {
    Small(84.0, R.string.recording_camera_small),
    Medium(BubbleSpot.DEFAULT.size, R.string.recording_camera_medium),
    Large(BubbleSpot.LARGE, R.string.recording_camera_large),
}

private enum class CameraCorner(val side: OverlaySide, val along: Double, val label: Int) {
    TopLeft(OverlaySide.LEFT, 0.0, R.string.recording_camera_top_left),
    TopRight(OverlaySide.RIGHT, 0.0, R.string.recording_camera_top_right),
    BottomLeft(OverlaySide.LEFT, 1.0, R.string.recording_camera_bottom_left),
    BottomRight(OverlaySide.RIGHT, 1.0, R.string.recording_camera_bottom_right);

    fun holds(spot: BubbleSpot): Boolean =
        side == spot.side && abs(along - spot.along) < CORNER_REACH
}

@Composable
private fun CameraChoices(camera: CameraLook, enabled: Boolean, onCamera: (CameraLook) -> Unit) {
    val spot = camera.spot
    SettingsChoice(
        title = stringResource(R.string.recording_camera_corner),
        options = CameraCorner.entries,
        selected = CameraCorner.entries.firstOrNull { it.holds(spot) },
        label = {
            stringResource(
                it?.label
                    ?: if (spot.side == OverlaySide.LEFT) R.string.recording_camera_left
                    else R.string.recording_camera_right
            )
        },
        rowEnabled = enabled,
        onSelect = {
            if (it != null)
                onCamera(camera.copy(spot = spot.copy(side = it.side, along = it.along)))
        },
    )
    SettingsChoice(
        title = stringResource(R.string.recording_camera_shape),
        options = listOf(true, false),
        selected = camera.round,
        label = {
            stringResource(
                if (it) R.string.recording_camera_round else R.string.recording_camera_square
            )
        },
        rowEnabled = enabled,
        onSelect = { onCamera(camera.copy(round = it)) },
    )
    SettingsChoice(
        title = stringResource(R.string.recording_camera_size),
        options = CameraSize.entries,
        selected = CameraSize.entries.minBy { abs(it.points - spot.size) },
        label = { stringResource(it.label) },
        rowEnabled = enabled,
        onSelect = { onCamera(camera.copy(spot = spot.copy(size = it.points))) },
    )
}

private const val CORNER_REACH = 0.05
