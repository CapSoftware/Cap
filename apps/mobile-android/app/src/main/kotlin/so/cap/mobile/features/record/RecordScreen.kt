package so.cap.mobile.features.record

import android.view.SurfaceHolder
import android.view.SurfaceView
import androidx.activity.compose.BackHandler
import androidx.activity.compose.LocalActivity
import androidx.annotation.DrawableRes
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.spring
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.keepScreenOn
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.core.content.ContextCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LifecycleEventEffect
import kotlinx.coroutines.delay
import so.cap.media.CameraCapture.Facing
import so.cap.media.VideoEncoderCapabilities
import so.cap.mobile.R
import so.cap.mobile.app.FirstRunPreferences
import so.cap.mobile.app.RecordingCoordinator
import so.cap.mobile.app.RecordingDefaults
import so.cap.mobile.app.SessionModel
import so.cap.mobile.app.SettingsPreferences
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.features.permissions.PermissionOutcome
import so.cap.mobile.features.permissions.RuntimeAppPermission
import so.cap.mobile.features.permissions.RuntimePermissionPrimeSheet
import so.cap.mobile.features.permissions.granted
import so.cap.mobile.features.permissions.rememberRuntimePermissionRequester

private val Glass = Color.White.copy(alpha = 0.16f)

@Composable
fun RecordScreen(
    session: SessionModel,
    coordinator: RecordingCoordinator,
    folderId: String?,
    settings: SettingsPreferences,
    firstRun: FirstRunPreferences,
    onOpenSettings: () -> Unit,
    onOpenLibrary: () -> Unit,
    onOpenCap: (String) -> Unit,
) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val loadedDefaults by
        produceState<RecordingDefaults?>(null) {
            value = settings.recordingDefaults()
        }
    val defaults = loadedDefaults ?: return
    val countdown = remember(scope) { RecordingCountdown(scope) }
    val model =
        remember(defaults) {
            RecordModel(
                session,
                coordinator.recordings,
                coordinator,
                folderId,
                scope,
                defaults = defaults,
                capVideoFrameRate = VideoEncoderCapabilities::capFrameRate,
            )
        }
    val recorder = remember {
        CameraRecorder(context.applicationContext, model, coordinator.recordings)
    }
    LaunchedEffect(model) { model.commands.collect(recorder::execute) }
    val permissions = rememberRuntimePermissionRequester(firstRun)
    var cameraPrimeShown by rememberSaveable { mutableStateOf(false) }
    val refreshPermissions = {
        model.prepare(
            RuntimeAppPermission.Camera.granted(context),
            RuntimeAppPermission.Microphone.granted(context),
        )
    }
    LifecycleEventEffect(Lifecycle.Event.ON_START) { refreshPermissions() }
    LaunchedEffect(model) { refreshPermissions() }
    LaunchedEffect(model.phase) {
        if (
            model.phase == RecordPhase.CameraDenied &&
                !cameraPrimeShown &&
                permissions.prime == null
        ) {
            cameraPrimeShown = true
            permissions.ask(RuntimeAppPermission.Camera) { refreshPermissions() }
        }
    }
    LifecycleEventEffect(Lifecycle.Event.ON_STOP) {
        countdown.cancel()
        model.pause()
    }
    DisposableEffect(model) {
        coordinator.isRecorderVisible = true
        onDispose {
            coordinator.isRecorderVisible = false
            model.teardown()
            recorder.release()
        }
    }
    val configuration = LocalConfiguration.current
    LaunchedEffect(configuration) {
        model.setDisplayRotation(ContextCompat.getDisplayOrDefault(context).rotation * 90)
    }
    val activity = LocalActivity.current
    val recording = model.isRecording
    val countingDown = countdown.remaining != null
    val recorderDark = isSystemInDarkTheme() || countingDown || recording
    DisposableEffect(activity, recorderDark) {
        val insets =
            activity?.window?.let { WindowCompat.getInsetsController(it, it.decorView) }
                ?: return@DisposableEffect onDispose {}
        val lightStatusBars = insets.isAppearanceLightStatusBars
        val lightNavigationBars = insets.isAppearanceLightNavigationBars
        insets.isAppearanceLightStatusBars = !recorderDark
        insets.isAppearanceLightNavigationBars = !recorderDark
        onDispose {
            insets.isAppearanceLightStatusBars = lightStatusBars
            insets.isAppearanceLightNavigationBars = lightNavigationBars
        }
    }
    DisposableEffect(recording) {
        val insets = activity?.window?.let { WindowCompat.getInsetsController(it, it.decorView) }
        if (recording) {
            insets?.systemBarsBehavior =
                WindowInsetsControllerCompat.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
            insets?.hide(WindowInsetsCompat.Type.systemBars())
        }
        onDispose {
            insets?.show(WindowInsetsCompat.Type.systemBars())
        }
    }
    var confirmingDiscard by remember { mutableStateOf(false) }
    val close: () -> Unit = {
        if (countingDown) {
            countdown.cancel()
        } else if (model.isRecording) {
            confirmingDiscard = true
        }
    }
    BackHandler(enabled = countingDown || model.isRecording, onBack = close)

    val startCameraRecording = {
        val begin: () -> Unit = { countdown.start(defaults.countdownSeconds) { model.record() } }
        if (model.microphoneOn && !model.hasMicrophone) {
            permissions.ask(RuntimeAppPermission.Microphone) { outcome ->
                model.updateMicrophonePermission(RuntimeAppPermission.Microphone.granted(context))
                if (outcome != PermissionOutcome.Cancelled) begin()
            }
        } else {
            begin()
        }
    }

    CapTheme(darkTheme = recorderDark) {
        if (confirmingDiscard) {
            AlertDialog(
                onDismissRequest = { confirmingDiscard = false },
                title = { Text(stringResource(R.string.recorder_discard_title)) },
                text = { Text(stringResource(R.string.recorder_discard_message)) },
                confirmButton = {
                    TextButton(
                        onClick = {
                            confirmingDiscard = false
                            model.discard()
                        }
                    ) {
                        Text(
                            stringResource(R.string.recorder_discard),
                            color = MaterialTheme.colorScheme.error,
                        )
                    }
                },
                dismissButton = {
                    TextButton(onClick = { confirmingDiscard = false }) {
                        Text(stringResource(R.string.recorder_keep))
                    }
                },
            )
        }
        Box(
            Modifier.fillMaxSize()
                .background(Color.Black)
                .then(if (recording) Modifier.keepScreenOn() else Modifier),
            contentAlignment = Alignment.Center,
        ) {
            Controls(
                model,
                coordinator,
                onOpenCap,
                onOpenSettings,
                onOpenLibrary,
                session,
                countdown,
                defaults.countdownSeconds,
                startCameraRecording,
                permissions,
                cameraPreview = { modifier -> Viewfinder(recorder, modifier) },
            )
            when (val phase = model.phase) {
                RecordPhase.CameraDenied ->
                    Blocked(
                        icon = R.drawable.ic_videocam,
                        title = stringResource(R.string.recorder_camera_denied_title),
                        message = stringResource(R.string.recorder_camera_denied_message),
                        action =
                            R.string.permission_camera_allow to
                                {
                                    permissions.ask(RuntimeAppPermission.Camera) {
                                        refreshPermissions()
                                    }
                                },
                    )
                is RecordPhase.Unavailable ->
                    Blocked(
                        icon = R.drawable.ic_videocam_off,
                        title = stringResource(R.string.recorder_camera_unavailable),
                        message = phase.message,
                        action = null,
                    )
                RecordPhase.Preparing -> CircularProgressIndicator(color = Color.White)
                else -> Unit
            }
        }
        RuntimePermissionPrimeSheet(permissions)
    }
}

private data class SavedCapture(val seconds: Long)

private const val SAVED_HOME_MILLIS = 6_000L
private const val FREE_LIMIT_WARNING_SECONDS = 30L

@Composable
private fun Controls(
    model: RecordModel,
    coordinator: RecordingCoordinator,
    onOpenCap: (String) -> Unit,
    onOpenSettings: () -> Unit,
    onOpenLibrary: () -> Unit,
    session: SessionModel,
    countdown: RecordingCountdown,
    countdownSeconds: Int,
    startCameraRecording: () -> Unit,
    permissions: so.cap.mobile.features.permissions.RuntimePermissionRequester,
    cameraPreview: @Composable (Modifier) -> Unit,
) {
    val haptics = LocalHapticFeedback.current
    val context = LocalContext.current
    val phase = model.phase
    val cameraRecording = phase as? RecordPhase.Recording
    val counting = countdown.remaining != null
    var savedCapture by remember { mutableStateOf<SavedCapture?>(null) }
    val afterItem = coordinator.afterItem()
    LaunchedEffect(savedCapture) {
        val shown = savedCapture ?: return@LaunchedEffect
        delay(SAVED_HOME_MILLIS)
        if (savedCapture == shown) savedCapture = null
    }
    LaunchedEffect(phase, afterItem) {
        if (savedCapture != null && phase == RecordPhase.Ready && afterItem == null) {
            savedCapture = null
        }
    }
    val visualPhase =
        when {
            counting -> RecorderVisualPhase.Countdown
            cameraRecording != null ->
                if (cameraRecording.paused) RecorderVisualPhase.Paused else RecorderVisualPhase.Live
            savedCapture != null -> RecorderVisualPhase.Saved
            else -> RecorderVisualPhase.Idle
        }
    val open = visualPhase == RecorderVisualPhase.Idle || visualPhase == RecorderVisualPhase.Saved
    val ticking by
        produceState(initialValue = 0, visualPhase) {
            if (visualPhase != RecorderVisualPhase.Live) return@produceState
            while (true) {
                value++
                delay(1_000)
            }
        }
    val liveSeconds = ticking.let { cameraRecording?.elapsedNow()?.inWholeSeconds ?: 0L }
    val clock = recordingClock(liveSeconds)
    val limitSeconds = if (cameraRecording != null) model.limit?.inWholeSeconds else null
    val remainingSeconds = limitSeconds?.let { (it - liveSeconds).coerceAtLeast(0) }
    val readout =
        when (visualPhase) {
            RecorderVisualPhase.Countdown -> (countdown.remaining ?: countdownSeconds).toString()
            RecorderVisualPhase.Saved -> recordingClock(savedCapture?.seconds ?: liveSeconds)
            RecorderVisualPhase.Live,
            RecorderVisualPhase.Paused ->
                if (limitSeconds != null) "$clock/${recordingClock(limitSeconds)}" else clock
            else -> recordingClock(0)
        }
    val readoutWarning =
        remainingSeconds != null &&
            remainingSeconds <= FREE_LIMIT_WARNING_SECONDS &&
            (visualPhase == RecorderVisualPhase.Live || visualPhase == RecorderVisualPhase.Paused)
    val caption =
        if (readoutWarning) {
            stringResource(R.string.recorder_free_limit_caption)
        } else {
            stringResource(
                when (visualPhase) {
                    RecorderVisualPhase.Countdown -> R.string.recorder_countdown_caption
                    RecorderVisualPhase.Saved -> R.string.recorder_stopped_instant_caption
                    else -> R.string.recorder_instant_caption
                }
            )
        }
    val modes =
        listOf(
            RecorderDialMode(
                id = "INSTANT",
                title = stringResource(R.string.recorder_mode_instant),
                label = stringResource(R.string.recorder_mode_instant_short),
            ),
            RecorderDialMode(
                id = "STUDIO",
                title = stringResource(R.string.recorder_mode_studio),
                label = stringResource(R.string.recorder_mode_studio_short),
                enabled = false,
            ),
            RecorderDialMode(
                id = "SCREENSHOT",
                title = stringResource(R.string.recorder_mode_screenshot),
                label = stringResource(R.string.recorder_mode_screenshot_short),
                enabled = false,
            ),
        )
    val cameraOn =
        phase == RecordPhase.Ready ||
            phase is RecordPhase.Recording ||
            phase == RecordPhase.Finishing
    val shutter: () -> Unit = {
        when {
            counting -> {
                haptics.performHapticFeedback(HapticFeedbackType.ToggleOff)
                countdown.cancel()
            }
            model.isRecording -> {
                haptics.performHapticFeedback(HapticFeedbackType.ToggleOff)
                savedCapture = SavedCapture(liveSeconds)
                model.stop()
            }
            else -> {
                haptics.performHapticFeedback(HapticFeedbackType.ToggleOn)
                startCameraRecording()
            }
        }
    }
    RecorderHome(
        modes = modes,
        mode = "INSTANT",
        onMode = {},
        phase = visualPhase,
        readout = readout,
        caption = caption,
        clock = clock,
        microphoneOn = model.microphoneOn && model.hasMicrophone,
        cameraOn = cameraOn,
        cameraVisible = true,
        cameraInteractive = false,
        readoutWarning = readoutWarning,
        accessoryVisible = open || model.isRecording,
        shutterEnabled = counting || phase == RecordPhase.Ready || model.isRecording,
        screenshot = false,
        saved = savedCapture != null,
        onShutter = shutter,
        onPause = model::toggleRecordingPause,
        onMicrophone = {
            if (model.hasMicrophone) {
                model.toggleMicrophone()
            } else {
                permissions.ask(RuntimeAppPermission.Microphone) { outcome ->
                    model.updateMicrophonePermission(
                        RuntimeAppPermission.Microphone.granted(context)
                    )
                    if (outcome == PermissionOutcome.Granted && !model.microphoneOn) {
                        model.toggleMicrophone()
                    }
                }
            }
        },
        onCamera = {},
        onLibrary = onOpenLibrary,
        onSettings = onOpenSettings,
        accountName = session.bootstrap?.user?.displayName.orEmpty(),
        accountImageUrl = session.bootstrap?.user?.imageUrl,
        cameraPreview = cameraPreview,
    ) {
        if (open || model.isRecording) {
            val turn by
                animateFloatAsState(
                    if (model.facing == Facing.BACK) 180f else 0f,
                    spring(stiffness = 300f),
                )
            GlassIconButton(
                icon = R.drawable.ic_cameraswitch,
                label =
                    stringResource(
                        if (model.facing == Facing.FRONT) R.string.recorder_flip_to_back
                        else R.string.recorder_flip_to_front
                    ),
                size = 40,
                enabled = !model.isFlipping && (phase == RecordPhase.Ready || model.isRecording),
                turn = turn,
                onClick = model::flip,
            )
        }
    }
}

@Composable
private fun Viewfinder(recorder: CameraRecorder, modifier: Modifier) {
    AndroidView(
        modifier = modifier,
        factory = { context ->
            SurfaceView(context).apply {
                holder.addCallback(
                    object : SurfaceHolder.Callback {
                        override fun surfaceCreated(holder: SurfaceHolder) = Unit

                        override fun surfaceChanged(
                            holder: SurfaceHolder,
                            format: Int,
                            width: Int,
                            height: Int,
                        ) {
                            recorder.setViewfinder(holder.surface)
                        }

                        override fun surfaceDestroyed(holder: SurfaceHolder) {
                            recorder.setViewfinder(null)
                        }
                    }
                )
            }
        },
    )
}

@Composable
private fun GlassIconButton(
    @DrawableRes icon: Int,
    label: String,
    size: Int,
    enabled: Boolean,
    onClick: () -> Unit,
    turn: Float = 0f,
) {
    Box(
        Modifier.size(size.dp)
            .clip(CircleShape)
            .background(Glass)
            .clickable(enabled = enabled, role = Role.Button, onClick = onClick)
            .semantics { contentDescription = label }
            .alpha(if (enabled) 1f else 0.5f),
        contentAlignment = Alignment.Center,
    ) {
        Icon(
            painterResource(icon),
            contentDescription = null,
            modifier = Modifier.size(20.dp).graphicsLayer { rotationY = turn },
            tint = Color.White,
        )
    }
}

@Composable
private fun Blocked(
    @DrawableRes icon: Int,
    title: String,
    message: String,
    action: Pair<Int, () -> Unit>?,
) {
    Column(
        Modifier.padding(horizontal = 40.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        Icon(
            painterResource(icon),
            contentDescription = null,
            modifier = Modifier.size(44.dp),
            tint = Color.White.copy(alpha = 0.6f),
        )
        Text(
            title,
            style = MaterialTheme.typography.titleLarge,
            fontWeight = FontWeight.Bold,
            color = Color.White,
            textAlign = TextAlign.Center,
        )
        Text(
            message,
            style = MaterialTheme.typography.bodyMedium,
            color = Color.White.copy(alpha = 0.7f),
            textAlign = TextAlign.Center,
        )
        if (action != null) {
            Button(
                onClick = action.second,
                modifier = Modifier.padding(top = 8.dp),
                colors =
                    ButtonDefaults.buttonColors(
                        containerColor = Color.White,
                        contentColor = Color.Black,
                    ),
            ) {
                Text(stringResource(action.first), fontWeight = FontWeight.SemiBold)
            }
        }
    }
}
