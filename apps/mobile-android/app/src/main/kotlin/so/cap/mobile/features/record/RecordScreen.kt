package so.cap.mobile.features.record

import android.view.SurfaceHolder
import android.view.SurfaceView
import androidx.activity.compose.BackHandler
import androidx.activity.compose.LocalActivity
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.PickVisualMediaRequest
import androidx.activity.result.contract.ActivityResultContracts
import androidx.annotation.DrawableRes
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.spring
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.height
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
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.referentialEqualityPolicy
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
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
import androidx.compose.ui.platform.LocalResources
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.selected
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
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.drop
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import so.cap.kit.DeepLink
import so.cap.kit.RecorderLaunchMode
import so.cap.media.CameraCapture.Facing
import so.cap.media.VideoEncoderCapabilities
import so.cap.mobile.R
import so.cap.mobile.app.CapturePreferences
import so.cap.mobile.app.FirstRunPreferences
import so.cap.mobile.app.RecorderSurfaceCenter
import so.cap.mobile.app.RecordingCoordinator
import so.cap.mobile.app.RecordingDefaults
import so.cap.mobile.app.ScreenshotProjects
import so.cap.mobile.app.SessionModel
import so.cap.mobile.app.SettingsPreferences
import so.cap.mobile.app.StudioProjects
import so.cap.mobile.app.Toast
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.features.permissions.PermissionOutcome
import so.cap.mobile.features.permissions.RuntimeAppPermission
import so.cap.mobile.features.permissions.RuntimePermissionPrimeSheet
import so.cap.mobile.features.permissions.granted
import so.cap.mobile.features.permissions.rememberRuntimePermissionRequester
import so.cap.mobile.features.screenshot.importScreenshot
import so.cap.mobile.services.RecorderSurfaceAvailability
import so.cap.mobile.services.ScreenCaptureConsent
import so.cap.mobile.services.ScreenRecordingService
import so.cap.mobile.services.ScreenRecordingState
import so.cap.mobile.services.ScreenshotService
import so.cap.mobile.services.ScreenshotState
import so.cap.mobile.services.StudioRecordingService
import so.cap.mobile.services.StudioRecordingState

private val Glass = Color.White.copy(alpha = 0.16f)
private val Selected = Color.White.copy(alpha = 0.22f)

@Composable
fun RecordScreen(
    session: SessionModel,
    coordinator: RecordingCoordinator,
    folderId: String?,
    capture: CapturePreferences,
    studioProjects: StudioProjects,
    screenshotProjects: ScreenshotProjects,
    settings: SettingsPreferences,
    firstRun: FirstRunPreferences,
    launch: DeepLink.OpenRecorder?,
    surfaces: RecorderSurfaceCenter,
    onOpenSettings: () -> Unit,
    onOpenLibrary: () -> Unit,
    onOpenStudio: (String) -> Unit,
    onOpenScreenshot: (String) -> Unit,
    onOpenCap: (String) -> Unit,
) {
    val context = LocalContext.current
    val activity = LocalActivity.current
    val scope = rememberCoroutineScope()
    val loadedDefaults by
        produceState<RecordingDefaults?>(null) {
            value = settings.recordingDefaults()
        }
    val defaults = loadedDefaults ?: return
    val countdown = remember(scope) { RecordingCountdown(scope) }
    val cancelCountdown: () -> Unit = {
        countdown.cancel()
        ScreenRecordingService.cancelCountdown(context)
        StudioRecordingService.cancelCountdown(context)
    }
    var captureMode by rememberSaveable { mutableStateOf(CaptureMode.INSTANT) }
    var modeRestored by rememberSaveable { mutableStateOf(false) }
    LaunchedEffect(capture) {
        if (modeRestored) return@LaunchedEffect
        modeRestored = true
        capture
            .mode()
            ?.let { saved -> CaptureMode.entries.firstOrNull { it.name == saved } }
            ?.let { captureMode = it }
    }
    val chooseMode: (CaptureMode) -> Unit = { mode ->
        cancelCountdown()
        captureMode = mode
        capture.setMode(mode.name)
    }
    var studioCamera by rememberSaveable { mutableStateOf(defaults.cameraOn) }
    var studioMicrophone by rememberSaveable { mutableStateOf(defaults.microphoneOn) }
    val studio by StudioRecordingService.current.collectAsState()
    val screenshot by ScreenshotService.current.collectAsState()
    var screenshotDelay by rememberSaveable { mutableStateOf(ScreenshotDelay.THREE) }
    val screenshotConsent =
        rememberLauncherForActivityResult(ScreenCaptureConsent()) { granted ->
            if (granted != null && captureMode == CaptureMode.SCREENSHOT) {
                ScreenshotService.start(context, granted, screenshotDelay.seconds)
                activity?.moveTaskToBack(true)
            }
        }
    val resources = LocalResources.current
    var importing by remember { mutableStateOf(false) }
    val screenshotPicker =
        rememberLauncherForActivityResult(ActivityResultContracts.PickVisualMedia()) { uri ->
            if (uri == null) return@rememberLauncherForActivityResult
            importing = true
            scope.launch {
                val id =
                    withContext(Dispatchers.IO) {
                        importScreenshot(context.contentResolver, screenshotProjects, uri)
                    }
                importing = false
                if (id != null) {
                    onOpenScreenshot(id)
                } else {
                    session.toasts.show(
                        resources.getString(R.string.screenshot_import_failed),
                        R.drawable.ic_warning,
                        Toast.Style.Error,
                    )
                }
            }
        }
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
    val studioConsent =
        rememberLauncherForActivityResult(ScreenCaptureConsent()) { granted ->
            if (
                granted != null &&
                    captureMode == CaptureMode.STUDIO &&
                    studio == StudioRecordingState.Idle
            ) {
                StudioRecordingService.start(
                    context,
                    granted,
                    studioCamera,
                    studioMicrophone,
                    quality = defaults.quality,
                    framesPerSecond = defaults.framesPerSecond,
                    countdownSeconds = defaults.countdownSeconds,
                )
            }
        }
    var lastProject by remember { mutableStateOf<String?>(null) }
    LaunchedEffect(captureMode, studio) {
        if (captureMode != CaptureMode.STUDIO) return@LaunchedEffect
        lastProject = withContext(Dispatchers.IO) { studioProjects.all().firstOrNull()?.id }
    }
    val consent =
        rememberLauncherForActivityResult(ScreenCaptureConsent()) { granted ->
            if (
                granted != null &&
                    captureMode == CaptureMode.INSTANT &&
                    model.mode == RecordMode.SCREEN &&
                    model.screen == ScreenRecordingState.Idle
            ) {
                ScreenRecordingService.start(
                    context,
                    granted,
                    model.screenMicrophone,
                    quality = defaults.quality,
                    framesPerSecond = defaults.framesPerSecond,
                    countdownSeconds = defaults.countdownSeconds,
                )
            }
        }
    LaunchedEffect(model) {
        model.screenCommands.collect { command ->
            when (command) {
                ScreenCommand.AskConsent -> consent.launch(Unit)
                ScreenCommand.Stop -> ScreenRecordingService.stop(context)
            }
        }
    }
    LaunchedEffect(model) { ScreenRecordingService.current.collect(model::screenChanged) }
    val permissions = rememberRuntimePermissionRequester(firstRun)
    var cameraPrimeShown by rememberSaveable { mutableStateOf(false) }
    val refreshPermissions = {
        if (captureMode == CaptureMode.INSTANT) {
            model.prepare(
                RuntimeAppPermission.Camera.granted(context),
                RuntimeAppPermission.Microphone.granted(context),
            )
        }
    }
    LifecycleEventEffect(Lifecycle.Event.ON_START) { refreshPermissions() }
    LaunchedEffect(model) { refreshPermissions() }
    LaunchedEffect(model.phase, model.mode) {
        if (
            captureMode == CaptureMode.INSTANT &&
                model.mode == RecordMode.CAMERA &&
                model.phase == RecordPhase.CameraDenied &&
                !cameraPrimeShown &&
                permissions.prime == null
        ) {
            cameraPrimeShown = true
            permissions.ask(RuntimeAppPermission.Camera) { refreshPermissions() }
        }
    }
    LaunchedEffect(model.mode) {
        if (
            model.mode == RecordMode.SCREEN &&
                !RuntimeAppPermission.Notifications.granted(context) &&
                permissions.prime == null
        ) {
            permissions.ask(RuntimeAppPermission.Notifications) {}
        }
    }
    LifecycleEventEffect(Lifecycle.Event.ON_STOP) {
        countdown.cancel()
        model.pause()
    }
    LaunchedEffect(model) {
        snapshotFlow { captureMode }
            .drop(1)
            .collect { mode ->
                if (mode != CaptureMode.INSTANT) {
                    model.pause()
                } else {
                    refreshPermissions()
                }
            }
    }
    LaunchedEffect(model.phase) { surfaces.publishCamera(model.phase) }
    DisposableEffect(model) {
        coordinator.isRecorderVisible = true
        onDispose {
            coordinator.isRecorderVisible = false
            surfaces.publishCamera(null)
            model.teardown()
            recorder.release()
        }
    }
    val configuration = LocalConfiguration.current
    LaunchedEffect(configuration) {
        model.setDisplayRotation(ContextCompat.getDisplayOrDefault(context).rotation * 90)
    }
    val studioRecording = studio as? StudioRecordingState.Recording
    val recording = model.isRecording || studioRecording != null
    val countingDown =
        countdown.remaining != null ||
            model.screen is ScreenRecordingState.Counting ||
            studio is StudioRecordingState.Counting
    val recorderDark =
        isSystemInDarkTheme() ||
            countingDown ||
            recording ||
            model.screen is ScreenRecordingState.Recording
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
            cancelCountdown()
        } else if (model.isRecording) {
            confirmingDiscard = true
        }
    }
    BackHandler(enabled = countingDown || model.isRecording, onBack = close)

    val startCameraRecording = {
        val begin: () -> Unit = { countdown.start(defaults.countdownSeconds) { model.record() } }
        if (model.screenMicrophone && !model.hasMicrophone) {
            permissions.ask(RuntimeAppPermission.Microphone) { outcome ->
                model.updateMicrophonePermission(RuntimeAppPermission.Microphone.granted(context))
                if (outcome != PermissionOutcome.Cancelled) begin()
            }
        } else {
            begin()
        }
    }
    val startScreenRecording = {
        if (model.screenMicrophone && !model.hasMicrophone) {
            permissions.ask(RuntimeAppPermission.Microphone) { outcome ->
                model.updateMicrophonePermission(RuntimeAppPermission.Microphone.granted(context))
                if (outcome != PermissionOutcome.Cancelled) model.recordScreen()
            }
        } else {
            model.recordScreen()
        }
    }
    val startStudioCapture = {
        val begin: () -> Unit = {
            if (studio is StudioRecordingState.Recording) StudioRecordingService.stop(context)
            else studioConsent.launch(Unit)
        }
        val askCamera: () -> Unit = {
            if (studioCamera && !RuntimeAppPermission.Camera.granted(context)) {
                permissions.ask(RuntimeAppPermission.Camera) { outcome ->
                    if (outcome != PermissionOutcome.Cancelled) {
                        if (!RuntimeAppPermission.Camera.granted(context)) studioCamera = false
                        begin()
                    }
                }
            } else {
                begin()
            }
        }
        if (studioMicrophone && !RuntimeAppPermission.Microphone.granted(context)) {
            permissions.ask(RuntimeAppPermission.Microphone) { outcome ->
                if (outcome != PermissionOutcome.Cancelled) {
                    if (!RuntimeAppPermission.Microphone.granted(context)) {
                        studioMicrophone = false
                    }
                    askCamera()
                }
            }
        } else {
            askCamera()
        }
    }
    val toggleStudioCamera = camera@{
        if (studio is StudioRecordingState.Recording) return@camera
        if (studioCamera) {
            studioCamera = false
        } else if (RuntimeAppPermission.Camera.granted(context)) {
            studioCamera = true
        } else {
            permissions.ask(RuntimeAppPermission.Camera) { outcome ->
                if (outcome == PermissionOutcome.Granted) studioCamera = true
            }
        }
    }
    val toggleStudioMicrophone = {
        if (studioMicrophone) {
            studioMicrophone = false
        } else if (RuntimeAppPermission.Microphone.granted(context)) {
            studioMicrophone = true
        } else {
            permissions.ask(RuntimeAppPermission.Microphone) { outcome ->
                if (outcome == PermissionOutcome.Granted) studioMicrophone = true
            }
        }
    }

    var handledLaunch by remember {
        mutableStateOf<DeepLink.OpenRecorder?>(null, policy = referentialEqualityPolicy())
    }
    LaunchedEffect(
        launch,
        model.phase,
        model.mode,
        model.screen,
        captureMode,
        studio,
        screenshot,
        countdown.remaining,
    ) {
        val request = launch ?: return@LaunchedEffect
        if (handledLaunch === request) return@LaunchedEffect
        val requested =
            request.mode ?: recorderLaunchMode(capture.mode()) ?: RecorderLaunchMode.INSTANT
        val target = RecorderSurfaceAvailability.supported(requested)
        capture.setMode(target.name)
        val captureStarting =
            countdown.remaining != null ||
                model.screen is ScreenRecordingState.Counting ||
                studio is StudioRecordingState.Counting
        if (surfaces.state.value.active == null && !captureStarting) {
            val targetCaptureMode =
                when (target) {
                    RecorderLaunchMode.INSTANT -> CaptureMode.INSTANT
                    RecorderLaunchMode.STUDIO -> CaptureMode.STUDIO
                    RecorderLaunchMode.SCREENSHOT -> CaptureMode.SCREENSHOT
                }
            if (captureMode != targetCaptureMode) {
                chooseMode(targetCaptureMode)
                return@LaunchedEffect
            }
        }
        if (!request.start || surfaces.state.value.active != null || captureStarting) {
            handledLaunch = request
            return@LaunchedEffect
        }
        when (target) {
            RecorderLaunchMode.INSTANT -> {
                val recordMode =
                    if (capture.instantMode() == RecordMode.SCREEN.name) {
                        RecordMode.SCREEN
                    } else {
                        RecordMode.CAMERA
                    }
                if (model.mode != recordMode) {
                    model.choose(recordMode)
                    return@LaunchedEffect
                }
                when (recordMode) {
                    RecordMode.CAMERA ->
                        if (model.phase == RecordPhase.Ready) {
                            startCameraRecording()
                            handledLaunch = request
                        }
                    RecordMode.SCREEN ->
                        if (model.screen == ScreenRecordingState.Idle) {
                            startScreenRecording()
                            handledLaunch = request
                        }
                }
            }
            RecorderLaunchMode.STUDIO -> {
                if (studio == StudioRecordingState.Idle) startStudioCapture()
                handledLaunch = request
            }
            RecorderLaunchMode.SCREENSHOT -> {
                if (screenshot == ScreenshotState.Idle) screenshotConsent.launch(Unit)
                handledLaunch = request
            }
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
                captureMode,
                chooseMode,
                studio,
                screenshot,
                screenshotDelay,
                importing,
                { screenshotDelay = it },
                { screenshotConsent.launch(Unit) },
                {
                    screenshotPicker.launch(
                        PickVisualMediaRequest(ActivityResultContracts.PickVisualMedia.ImageOnly)
                    )
                },
                studioCamera,
                studioMicrophone,
                lastProject,
                toggleStudioCamera,
                toggleStudioMicrophone,
                startStudioCapture,
                onOpenStudio,
                onOpenCap,
                onOpenSettings,
                onOpenLibrary,
                session,
                countdown,
                defaults.countdownSeconds,
                cancelCountdown,
                startCameraRecording,
                startScreenRecording,
                capture,
                permissions,
                cameraPreview = { modifier -> Viewfinder(recorder, modifier) },
            )
            if (model.mode == RecordMode.CAMERA) {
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
    captureMode: CaptureMode,
    onChooseMode: (CaptureMode) -> Unit,
    studio: StudioRecordingState,
    screenshot: ScreenshotState,
    screenshotDelay: ScreenshotDelay,
    importing: Boolean,
    onScreenshotDelay: (ScreenshotDelay) -> Unit,
    onScreenshotCapture: () -> Unit,
    onScreenshotImport: () -> Unit,
    studioCamera: Boolean,
    studioMicrophone: Boolean,
    lastProject: String?,
    onToggleStudioCamera: () -> Unit,
    onToggleStudioMicrophone: () -> Unit,
    onStudioShutter: () -> Unit,
    onOpenStudio: (String) -> Unit,
    onOpenCap: (String) -> Unit,
    onOpenSettings: () -> Unit,
    onOpenLibrary: () -> Unit,
    session: SessionModel,
    countdown: RecordingCountdown,
    countdownSeconds: Int,
    onCancelCountdown: () -> Unit,
    startCameraRecording: () -> Unit,
    startScreenRecording: () -> Unit,
    capture: CapturePreferences,
    permissions: so.cap.mobile.features.permissions.RuntimePermissionRequester,
    cameraPreview: @Composable (Modifier) -> Unit,
) {
    val haptics = LocalHapticFeedback.current
    val context = LocalContext.current
    val phase = model.phase
    val cameraRecording = phase as? RecordPhase.Recording
    val screenRecording = model.screen as? ScreenRecordingState.Recording
    val studioRecording = studio as? StudioRecordingState.Recording
    val studioMicrophoneOn by StudioRecordingService.microphoneOn.collectAsState()
    val screenMicrophoneOn by ScreenRecordingService.microphoneOn.collectAsState()
    val counting =
        countdown.remaining != null ||
            model.screen is ScreenRecordingState.Counting ||
            studio is StudioRecordingState.Counting
    val serviceCountdown =
        (model.screen as? ScreenRecordingState.Counting)?.recordingAt
            ?: (studio as? StudioRecordingState.Counting)?.recordingAt
    val serviceCountdownRemaining = serviceCountdownSeconds(serviceCountdown)
    val instant = captureMode == CaptureMode.INSTANT
    val screenshotMode = captureMode == CaptureMode.SCREENSHOT
    val cameraMode = instant && model.mode == RecordMode.CAMERA
    val screenMode = instant && model.mode == RecordMode.SCREEN
    var savedCapture by remember { mutableStateOf<SavedCapture?>(null) }
    val afterItem = coordinator.afterItem()
    LaunchedEffect(savedCapture) {
        val shown = savedCapture ?: return@LaunchedEffect
        delay(SAVED_HOME_MILLIS)
        if (savedCapture == shown) savedCapture = null
    }
    LaunchedEffect(phase, model.screen, afterItem) {
        val settled = phase == RecordPhase.Ready && model.screen == ScreenRecordingState.Idle
        if (
            savedCapture != null &&
                captureMode == CaptureMode.INSTANT &&
                settled &&
                afterItem == null
        ) {
            savedCapture = null
        }
    }
    val visualPhase =
        when {
            counting -> RecorderVisualPhase.Countdown
            studioRecording != null ->
                if (studioRecording.paused) RecorderVisualPhase.Paused else RecorderVisualPhase.Live
            screenRecording != null ->
                if (screenRecording.paused) RecorderVisualPhase.Paused else RecorderVisualPhase.Live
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
    val liveSeconds = ticking.let {
        when {
            studioRecording != null -> studioRecording.elapsed(System.currentTimeMillis()) / 1000
            screenRecording != null -> screenRecording.elapsed(System.currentTimeMillis()) / 1000
            else -> cameraRecording?.elapsedNow()?.inWholeSeconds ?: 0L
        }
    }
    val clock = recordingClock(liveSeconds)
    val metrics = LocalResources.current.displayMetrics
    val frame =
        stringResource(R.string.screenshot_dimensions, metrics.widthPixels, metrics.heightPixels)
    val limitSeconds =
        if (cameraRecording != null || screenRecording != null || studioRecording != null) {
            model.limit?.inWholeSeconds
        } else null
    val remainingSeconds = limitSeconds?.let { (it - liveSeconds).coerceAtLeast(0) }
    val readout =
        when (visualPhase) {
            RecorderVisualPhase.Countdown ->
                (countdown.remaining ?: serviceCountdownRemaining ?: countdownSeconds).toString()
            RecorderVisualPhase.Saved -> recordingClock(savedCapture?.seconds ?: liveSeconds)
            RecorderVisualPhase.Live,
            RecorderVisualPhase.Paused ->
                if (limitSeconds != null) "$clock/${recordingClock(limitSeconds)}" else clock
            else -> if (screenshotMode) frame else recordingClock(0)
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
                    RecorderVisualPhase.Saved ->
                        when (captureMode) {
                            CaptureMode.STUDIO -> R.string.recorder_stopped_studio_caption
                            CaptureMode.SCREENSHOT -> R.string.recorder_stopped_screenshot_caption
                            else -> R.string.recorder_stopped_instant_caption
                        }
                    else ->
                        when (captureMode) {
                            CaptureMode.STUDIO -> R.string.recorder_studio_caption
                            CaptureMode.SCREENSHOT -> R.string.recorder_screenshot_caption
                            else -> R.string.recorder_instant_caption
                        }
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
            ),
            RecorderDialMode(
                id = "SCREENSHOT",
                title = stringResource(R.string.recorder_mode_screenshot),
                label = stringResource(R.string.recorder_mode_screenshot_short),
            ),
        )
    val cameraOn =
        cameraMode &&
            (phase == RecordPhase.Ready ||
                phase is RecordPhase.Recording ||
                phase == RecordPhase.Finishing)
    val shutter: () -> Unit = {
        if (screenshotMode) {
            if (screenshot == ScreenshotState.Idle && !importing) {
                haptics.performHapticFeedback(HapticFeedbackType.ToggleOn)
                onScreenshotCapture()
            }
        } else if (captureMode == CaptureMode.STUDIO) {
            when {
                studio is StudioRecordingState.Counting -> {
                    haptics.performHapticFeedback(HapticFeedbackType.ToggleOff)
                    onCancelCountdown()
                }
                studioRecording != null -> {
                    haptics.performHapticFeedback(HapticFeedbackType.ToggleOff)
                    savedCapture = SavedCapture(liveSeconds)
                    onStudioShutter()
                }
                else -> {
                    haptics.performHapticFeedback(HapticFeedbackType.ToggleOn)
                    onStudioShutter()
                }
            }
        } else if (screenMode) {
            val capturing = model.screen is ScreenRecordingState.Recording
            val cancelling = model.screen is ScreenRecordingState.Counting
            when {
                cancelling -> {
                    haptics.performHapticFeedback(HapticFeedbackType.ToggleOff)
                    onCancelCountdown()
                }
                capturing -> {
                    haptics.performHapticFeedback(HapticFeedbackType.ToggleOff)
                    savedCapture = SavedCapture(liveSeconds)
                    model.stopScreen()
                }
                else -> {
                    haptics.performHapticFeedback(HapticFeedbackType.ToggleOn)
                    startScreenRecording()
                }
            }
        } else {
            when {
                counting -> {
                    haptics.performHapticFeedback(HapticFeedbackType.ToggleOff)
                    onCancelCountdown()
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
    }
    RecorderHome(
        modes = modes,
        mode = captureMode.name,
        onMode = { id ->
            CaptureMode.entries
                .firstOrNull { it.name == id }
                ?.let {
                    if (it != captureMode) onChooseMode(it)
                }
        },
        phase = visualPhase,
        readout = readout,
        caption = caption,
        clock = clock,
        microphoneOn =
            when {
                captureMode == CaptureMode.STUDIO ->
                    if (studioRecording != null) studioMicrophoneOn else studioMicrophone
                screenRecording != null -> screenMicrophoneOn
                else -> model.screenMicrophone && model.hasMicrophone
            },
        cameraOn = if (captureMode == CaptureMode.STUDIO) studioCamera else cameraOn,
        cameraVisible = cameraMode || captureMode == CaptureMode.STUDIO,
        cameraInteractive = captureMode == CaptureMode.STUDIO && studioRecording == null,
        readoutWarning = readoutWarning,
        accessoryVisible = open || (cameraMode && model.isRecording),
        shutterEnabled =
            counting ||
                model.screen is ScreenRecordingState.Counting ||
                studio is StudioRecordingState.Counting ||
                captureMode == CaptureMode.STUDIO ||
                (screenshotMode && screenshot == ScreenshotState.Idle && !importing) ||
                (screenMode && model.screen == ScreenRecordingState.Idle) ||
                (cameraMode && phase == RecordPhase.Ready) ||
                model.isRecording ||
                screenRecording != null,
        screenshot = screenshotMode,
        saved = savedCapture != null,
        onShutter = shutter,
        onPause = {
            when {
                studioRecording != null -> StudioRecordingService.togglePause(context)
                screenRecording != null -> ScreenRecordingService.togglePause(context)
                else -> model.toggleRecordingPause()
            }
        },
        onMicrophone = {
            when {
                studioRecording != null -> StudioRecordingService.toggleMicrophone(context)
                screenRecording != null -> ScreenRecordingService.toggleMicrophone(context)
                captureMode == CaptureMode.STUDIO -> onToggleStudioMicrophone()
                model.hasMicrophone -> model.toggleScreenMicrophone()
                else ->
                    permissions.ask(RuntimeAppPermission.Microphone) { outcome ->
                        model.updateMicrophonePermission(
                            RuntimeAppPermission.Microphone.granted(context)
                        )
                        if (outcome == PermissionOutcome.Granted && !model.screenMicrophone) {
                            model.toggleScreenMicrophone()
                        }
                    }
            }
        },
        onCamera = {
            if (captureMode == CaptureMode.STUDIO) onToggleStudioCamera()
        },
        onLibrary = onOpenLibrary,
        onSettings = onOpenSettings,
        accountName = session.bootstrap?.user?.displayName.orEmpty(),
        accountImageUrl = session.bootstrap?.user?.imageUrl,
        cameraPreview = if (cameraMode) cameraPreview else null,
    ) {
        if (screenshotMode && open) {
            ScreenshotModePanel(
                delay = screenshotDelay,
                onDelay = onScreenshotDelay,
                onImport = onScreenshotImport,
            )
        }
        val cameraFlipVisible = cameraMode && (open || model.isRecording)
        if (instant && (open || cameraFlipVisible)) {
            Row(
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                if (open) {
                    ModePicker(
                        model.mode,
                        { mode ->
                            onCancelCountdown()
                            capture.setInstantMode(mode.name)
                            model.choose(mode)
                        },
                    )
                }
                if (cameraFlipVisible) {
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
                        enabled =
                            !model.isFlipping && (phase == RecordPhase.Ready || model.isRecording),
                        turn = turn,
                        onClick = model::flip,
                    )
                }
            }
        }
    }
}

@Composable
private fun ModePicker(
    mode: RecordMode,
    onChoose: (RecordMode) -> Unit,
    modifier: Modifier = Modifier,
) {
    Row(
        modifier.clip(CircleShape).background(Glass).padding(4.dp),
        horizontalArrangement = Arrangement.spacedBy(4.dp),
    ) {
        for ((option, title) in
            listOf(
                RecordMode.CAMERA to R.string.recorder_mode_camera,
                RecordMode.SCREEN to R.string.recorder_mode_screen,
            )) {
            val chosen = option == mode
            Box(
                Modifier.height(32.dp)
                    .clip(CircleShape)
                    .clickable(role = Role.Tab) { onChoose(option) }
                    .background(if (chosen) Selected else Color.Transparent)
                    .semantics { selected = chosen }
                    .padding(horizontal = 12.dp),
                contentAlignment = Alignment.Center,
            ) {
                Text(
                    stringResource(title),
                    style = MaterialTheme.typography.labelLarge,
                    fontWeight = FontWeight.SemiBold,
                    color = Color.White,
                )
            }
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
private fun serviceCountdownSeconds(recordingAt: Long?): Int? {
    val remaining by
        produceState(initialValue = recordingAt?.let(::secondsUntil), recordingAt) {
            val target = recordingAt
            if (target == null) {
                value = null
                return@produceState
            }
            while (true) {
                val left = target - System.currentTimeMillis()
                if (left <= 0) {
                    value = null
                    break
                }
                value = ((left + 999) / 1000).toInt()
                val nextSecond = left % 1000
                delay(if (nextSecond == 0L) 1000 else nextSecond)
            }
        }
    return remaining
}

private fun secondsUntil(target: Long): Int? {
    val left = target - System.currentTimeMillis()
    return if (left <= 0) null else ((left + 999) / 1000).toInt()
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
