package so.cap.mobile.features.record

import android.content.ActivityNotFoundException
import android.content.Intent
import android.net.Uri
import android.provider.Settings
import android.view.Surface
import androidx.activity.compose.BackHandler
import androidx.activity.compose.LocalActivity
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.PickVisualMediaRequest
import androidx.activity.result.contract.ActivityResultContracts
import androidx.annotation.DrawableRes
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.AlertDialog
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
import androidx.compose.runtime.saveable.Saver
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.keepScreenOn
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.platform.LocalResources
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.core.content.ContextCompat
import androidx.core.view.ViewCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LifecycleEventEffect
import kotlin.time.Duration
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.drop
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import so.cap.kit.DeepLink
import so.cap.kit.OverlayPermissionFlow
import so.cap.kit.OverlayStep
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
import so.cap.mobile.services.AppStatusBar
import so.cap.mobile.services.RecorderSurfaceAvailability
import so.cap.mobile.services.ScreenCaptureConsent
import so.cap.mobile.services.ScreenInsetsProbe
import so.cap.mobile.services.ScreenRecordingService
import so.cap.mobile.services.ScreenRecordingState
import so.cap.mobile.services.ScreenshotService
import so.cap.mobile.services.ScreenshotState
import so.cap.mobile.services.StudioRecordingService
import so.cap.mobile.services.StudioRecordingState

private val OverlayFlowSaver =
    Saver<OverlayPermissionFlow?, BooleanArray>(
        save = { flow -> flow?.let { booleanArrayOf(it.declined, it.inSettings) } },
        restore = { OverlayPermissionFlow(declined = it[0], inSettings = it[1]) },
    )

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
    onLaunchHandled: (DeepLink.OpenRecorder) -> Unit,
    surfaces: RecorderSurfaceCenter,
    current: Boolean,
    onOpenSettings: () -> Unit,
    onOpenLibrary: () -> Unit,
    onOpenCap: (String) -> Unit,
    onOpenStudio: (String) -> Unit,
    onOpenScreenshot: (String) -> Unit,
) {
    val context = LocalContext.current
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
            ?.let {
                captureMode = it
            }
    }
    val chooseMode: (CaptureMode) -> Unit = { mode ->
        cancelCountdown()
        captureMode = mode
        capture.setMode(mode.name)
    }
    var studioCamera by rememberSaveable { mutableStateOf(defaults.cameraOn) }
    var studioMicrophone by rememberSaveable { mutableStateOf(defaults.microphoneOn) }
    var screenCamera by rememberSaveable { mutableStateOf(defaults.cameraOn) }
    var withOverlay by rememberSaveable { mutableStateOf(false) }
    var overlayGranted by remember { mutableStateOf(Settings.canDrawOverlays(context)) }
    var overlayFlow by
        rememberSaveable(stateSaver = OverlayFlowSaver) {
            mutableStateOf<OverlayPermissionFlow?>(null)
        }
    var overlayFor by rememberSaveable { mutableStateOf<CaptureMode?>(null) }
    var overlayInSettings by rememberSaveable { mutableStateOf(false) }
    var overlaySheet by rememberSaveable { mutableStateOf(false) }
    val studio by StudioRecordingService.current.collectAsState()
    val view = LocalView.current
    val statusBar = {
        AppStatusBar(
            ViewCompat.getRootWindowInsets(view)
                ?.getInsets(WindowInsetsCompat.Type.statusBars())
                ?.top ?: 0,
            ScreenInsetsProbe.isTurned(view.display?.rotation ?: Surface.ROTATION_0),
        )
    }
    var cameraGranted by remember { mutableStateOf(RuntimeAppPermission.Camera.granted(context)) }
    LifecycleEventEffect(Lifecycle.Event.ON_RESUME) {
        cameraGranted = RuntimeAppPermission.Camera.granted(context)
    }
    var captureStarting by remember { mutableStateOf(false) }
    val studioConsent =
        rememberLauncherForActivityResult(ScreenCaptureConsent()) { granted ->
            if (
                granted != null &&
                    captureMode == CaptureMode.STUDIO &&
                    studio == StudioRecordingState.Idle
            ) {
                captureStarting = true
                StudioRecordingService.start(
                    context,
                    granted,
                    studioCamera,
                    studioMicrophone,
                    statusBar(),
                    overlay = withOverlay,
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
    val consent =
        rememberLauncherForActivityResult(ScreenCaptureConsent()) { granted ->
            if (
                granted != null &&
                    captureMode == CaptureMode.INSTANT &&
                    model.mode == RecordMode.SCREEN &&
                    model.screen == ScreenRecordingState.Idle
            ) {
                captureStarting = true
                ScreenRecordingService.start(
                    context,
                    granted,
                    model.screenMicrophone,
                    camera = screenCamera,
                    overlay = withOverlay,
                    quality = defaults.quality,
                    framesPerSecond = defaults.framesPerSecond,
                    countdownSeconds = defaults.countdownSeconds,
                )
            }
        }
    LaunchedEffect(studio, model.screen) {
        if (studio != StudioRecordingState.Idle || model.screen != ScreenRecordingState.Idle) {
            captureStarting = false
        }
    }
    fun proceed(step: OverlayStep) {
        when (step) {
            OverlayStep.Explain -> overlaySheet = true
            OverlayStep.OpenSettings -> {
                overlaySheet = false
                overlayInSettings = true
                coordinator.pendingOverlayMode = overlayFor
                try {
                    context.startActivity(
                        Intent(
                            Settings.ACTION_MANAGE_OVERLAY_PERMISSION,
                            Uri.fromParts("package", context.packageName, null),
                        )
                    )
                } catch (_: ActivityNotFoundException) {
                    overlayFlow?.returned(false)?.let(::proceed)
                }
            }
            is OverlayStep.Record -> {
                overlaySheet = false
                overlayInSettings = false
                coordinator.pendingOverlayMode = null
                overlayFlow = null
                overlayGranted = Settings.canDrawOverlays(context)
                withOverlay = step.overlay
                when (overlayFor) {
                    CaptureMode.INSTANT -> consent.launch(Unit)
                    CaptureMode.STUDIO -> studioConsent.launch(Unit)
                    else -> Unit
                }
                overlayFor = null
            }
        }
    }
    val askForOverlay: (CaptureMode?) -> Unit = { mode ->
        scope.launch {
            val flow =
                OverlayPermissionFlow(declined = mode != null && capture.overlayDeclined.first())
            overlayFlow = flow
            overlayFor = mode
            proceed(flow.start(Settings.canDrawOverlays(context)))
        }
    }
    LaunchedEffect(coordinator.pendingOverlayMode) {
        val pending = coordinator.pendingOverlayMode ?: return@LaunchedEffect
        if (overlayFor == null) overlayFor = pending
        if (overlayFlow == null)
            overlayFlow = OverlayPermissionFlow(declined = false, inSettings = true)
        overlayInSettings = true
    }
    LifecycleEventEffect(Lifecycle.Event.ON_RESUME) {
        overlayGranted = Settings.canDrawOverlays(context)
        if (!overlayInSettings) return@LifecycleEventEffect
        val flow = overlayFlow ?: OverlayPermissionFlow(declined = false, inSettings = true)
        overlayFlow = flow
        flow.returned(overlayGranted)?.let { step ->
            if (overlayGranted) capture.setOverlayDeclined(false)
            proceed(step)
        }
    }
    if (overlaySheet) {
        OverlaySheet(
            studio = overlayFor == CaptureMode.STUDIO,
            onAllow = { overlayFlow?.allow()?.let(::proceed) },
            onNotNow = {
                capture.setOverlayDeclined(true)
                overlayFlow?.notNow()?.let(::proceed)
            },
            onDismiss = {
                overlaySheet = false
                overlayFlow = null
                overlayFor = null
            },
        )
    }
    LaunchedEffect(model) {
        model.screenCommands.collect { command ->
            when (command) {
                ScreenCommand.AskConsent -> askForOverlay(CaptureMode.INSTANT)
                ScreenCommand.Stop -> ScreenRecordingService.stop(context)
            }
        }
    }
    LaunchedEffect(model) { ScreenRecordingService.current.collect(model::screenChanged) }
    val screenCountdown = (model.screen as? ScreenRecordingState.Counting)?.recordingAt
    val studioCountdown = (studio as? StudioRecordingState.Counting)?.recordingAt
    val serviceCountdown = screenCountdown ?: studioCountdown
    val serviceCountdownRemaining = serviceCountdownSeconds(serviceCountdown)
    val countingDown =
        countdown.remaining != null ||
            model.screen is ScreenRecordingState.Counting ||
            studio is StudioRecordingState.Counting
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
    LaunchedEffect(model.phase, model.mode, captureMode) {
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
    val activity = LocalActivity.current
    val resources = LocalResources.current
    var screenshotDelay by rememberSaveable { mutableStateOf(ScreenshotDelay.THREE) }
    val screenshot by ScreenshotService.current.collectAsState()
    val screenshotConsent =
        rememberLauncherForActivityResult(ScreenCaptureConsent()) { granted ->
            if (granted != null) {
                ScreenshotService.start(
                    context,
                    granted,
                    screenshotDelay.seconds,
                    statusBar(),
                )
                activity?.moveTaskToBack(true)
            }
        }
    var importing by remember { mutableStateOf(false) }
    val screenshotPicker =
        rememberLauncherForActivityResult(ActivityResultContracts.PickVisualMedia()) { uri ->
            if (uri == null) return@rememberLauncherForActivityResult
            importing = true
            val account = screenshotProjects.session()
            scope.launch {
                val id =
                    withContext(Dispatchers.IO) {
                        importScreenshot(context.contentResolver, screenshotProjects, uri, account)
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
    val recording = model.isRecording
    val recorderDark =
        isSystemInDarkTheme() ||
            countingDown ||
            model.isRecording ||
            model.screen is ScreenRecordingState.Recording ||
            studio is StudioRecordingState.Recording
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
        val askCamera: () -> Unit = {
            if (screenCamera && !RuntimeAppPermission.Camera.granted(context)) {
                permissions.ask(RuntimeAppPermission.Camera) { outcome ->
                    if (outcome != PermissionOutcome.Cancelled) {
                        if (!RuntimeAppPermission.Camera.granted(context)) screenCamera = false
                        model.recordScreen()
                    }
                }
            } else {
                model.recordScreen()
            }
        }
        if (model.screenMicrophone && !model.hasMicrophone) {
            permissions.ask(RuntimeAppPermission.Microphone) { outcome ->
                model.updateMicrophonePermission(RuntimeAppPermission.Microphone.granted(context))
                if (outcome != PermissionOutcome.Cancelled) askCamera()
            }
        } else {
            askCamera()
        }
    }
    val startStudioCapture = {
        val begin: () -> Unit = {
            if (studio is StudioRecordingState.Recording) StudioRecordingService.stop(context)
            else askForOverlay(CaptureMode.STUDIO)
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
        cameraGranted = RuntimeAppPermission.Camera.granted(context)
        if (studioCamera && cameraGranted) {
            studioCamera = false
        } else if (cameraGranted) {
            studioCamera = true
        } else {
            permissions.ask(RuntimeAppPermission.Camera) { outcome ->
                cameraGranted = RuntimeAppPermission.Camera.granted(context)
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
    val toggleScreenCamera = {
        cameraGranted = RuntimeAppPermission.Camera.granted(context)
        if (screenCamera && cameraGranted) {
            screenCamera = false
        } else if (cameraGranted) {
            screenCamera = true
        } else {
            permissions.ask(RuntimeAppPermission.Camera) { outcome ->
                cameraGranted = RuntimeAppPermission.Camera.granted(context)
                if (outcome == PermissionOutcome.Granted) screenCamera = true
            }
        }
    }

    var handledLaunch by remember {
        mutableStateOf<DeepLink.OpenRecorder?>(null, policy = referentialEqualityPolicy())
    }
    val handled: (DeepLink.OpenRecorder) -> Unit = { request ->
        handledLaunch = request
        onLaunchHandled(request)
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
            handled(request)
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
                            handled(request)
                        }
                    RecordMode.SCREEN ->
                        if (model.screen == ScreenRecordingState.Idle) {
                            startScreenRecording()
                            handled(request)
                        }
                }
            }
            RecorderLaunchMode.STUDIO -> {
                if (studio == StudioRecordingState.Idle) startStudioCapture()
                handled(request)
            }
            RecorderLaunchMode.SCREENSHOT -> {
                if (screenshot == ScreenshotState.Idle) screenshotConsent.launch(Unit)
                handled(request)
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
            val phase = model.phase
            val camera = captureMode == CaptureMode.INSTANT && model.mode == RecordMode.CAMERA
            Controls(
                model,
                coordinator,
                captureMode,
                chooseMode,
                StudioControls(
                    state = studio,
                    camera = studioCamera && cameraGranted,
                    microphone = studioMicrophone,
                    lastProject = lastProject,
                    onToggleCamera = toggleStudioCamera,
                    onToggleMicrophone = toggleStudioMicrophone,
                    onRecord = startStudioCapture,
                    onResume = onOpenStudio,
                ),
                ScreenshotControls(
                    delay = screenshotDelay,
                    busy = importing || screenshot != ScreenshotState.Idle,
                    onDelay = { screenshotDelay = it },
                    onCapture = { screenshotConsent.launch(Unit) },
                    onImport = {
                        screenshotPicker.launch(
                            PickVisualMediaRequest(
                                ActivityResultContracts.PickVisualMedia.ImageOnly
                            )
                        )
                    },
                ),
                OverlayControls(
                    screenCamera = screenCamera && cameraGranted,
                    overlayOff = !overlayGranted,
                    onToggleScreenCamera = toggleScreenCamera,
                    onTurnOnOverlay = { askForOverlay(null) },
                ),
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
                refreshPermissions,
                cameraPreview = { modifier -> Viewfinder(recorder, modifier) },
                livePreview = { modifier ->
                    LiveCameraBubble(
                        active = {
                            current &&
                                !captureStarting &&
                                studio == StudioRecordingState.Idle &&
                                model.screen == ScreenRecordingState.Idle
                        },
                        modifier = modifier,
                    )
                },
            )
        }
        RuntimePermissionPrimeSheet(permissions)
    }
}

private class OverlayControls(
    val screenCamera: Boolean,
    val overlayOff: Boolean,
    val onToggleScreenCamera: () -> Unit,
    val onTurnOnOverlay: () -> Unit,
)

private class StudioControls(
    val state: StudioRecordingState,
    val camera: Boolean,
    val microphone: Boolean,
    val lastProject: String?,
    val onToggleCamera: () -> Unit,
    val onToggleMicrophone: () -> Unit,
    val onRecord: () -> Unit,
    val onResume: (String) -> Unit,
)

private class ScreenshotControls(
    val delay: ScreenshotDelay,
    val busy: Boolean,
    val onDelay: (ScreenshotDelay) -> Unit,
    val onCapture: () -> Unit,
    val onImport: () -> Unit,
)

private const val FREE_LIMIT_WARNING_SECONDS = 30L

@Composable
private fun Controls(
    model: RecordModel,
    coordinator: RecordingCoordinator,
    captureMode: CaptureMode,
    onCaptureMode: (CaptureMode) -> Unit,
    studio: StudioControls,
    screenshot: ScreenshotControls,
    overlay: OverlayControls,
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
    refreshPermissions: () -> Unit,
    cameraPreview: (@Composable (Modifier) -> Unit)?,
    livePreview: @Composable (Modifier) -> Unit,
) {
    val haptics = LocalHapticFeedback.current
    val context = LocalContext.current
    val resources = LocalResources.current
    val phase = model.phase
    val finishing = phase == RecordPhase.Finishing
    val screenRecording = model.screen as? ScreenRecordingState.Recording
    val studioRecording = studio.state as? StudioRecordingState.Recording
    val screenMicrophoneOn by ScreenRecordingService.microphoneOn.collectAsState()
    val studioMicrophoneOn by StudioRecordingService.microphoneOn.collectAsState()
    val counting =
        countdown.remaining != null ||
            model.screen is ScreenRecordingState.Counting ||
            studio.state is StudioRecordingState.Counting
    val serviceCountdown =
        (model.screen as? ScreenRecordingState.Counting)?.recordingAt
            ?: (studio.state as? StudioRecordingState.Counting)?.recordingAt
    val serviceCountdownRemaining = serviceCountdownSeconds(serviceCountdown)
    var savedCapture by remember { mutableStateOf<SavedCapture?>(null) }
    val afterItem = coordinator.afterItem()
    LaunchedEffect(savedCapture) {
        val shown = savedCapture ?: return@LaunchedEffect
        delay(SAVED_HOME_MILLIS)
        if (savedCapture == shown) savedCapture = null
    }
    LaunchedEffect(phase, model.screen, afterItem) {
        val settled = phase == RecordPhase.Ready && model.screen == ScreenRecordingState.Idle
        if (savedCapture?.kind == CaptureMode.INSTANT && settled && afterItem == null) {
            savedCapture = null
        }
    }
    val visualPhase =
        when {
            counting -> RecorderVisualPhase.Countdown
            screenRecording != null ->
                if (screenRecording.paused) RecorderVisualPhase.Paused else RecorderVisualPhase.Live
            studioRecording != null ->
                if (studioRecording.paused) RecorderVisualPhase.Paused else RecorderVisualPhase.Live
            model.isRecording ->
                if ((phase as? RecordPhase.Recording)?.paused == true) RecorderVisualPhase.Paused
                else RecorderVisualPhase.Live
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
    val instant = captureMode == CaptureMode.INSTANT
    val cameraMode = instant && model.mode == RecordMode.CAMERA
    val screenMode = instant && model.mode == RecordMode.SCREEN
    val liveSeconds = ticking.let {
        when {
            screenRecording != null -> screenRecording.elapsed(System.currentTimeMillis()) / 1000
            studioRecording != null -> studioRecording.elapsed(System.currentTimeMillis()) / 1000
            phase is RecordPhase.Recording -> phase.elapsedNow().inWholeSeconds
            else -> 0L
        }
    }
    val clock = recordingClock(liveSeconds)
    val frame =
        resources.displayMetrics.let { metrics ->
            stringResource(
                R.string.screenshot_dimensions,
                metrics.widthPixels,
                metrics.heightPixels,
            )
        }
    val saved = savedCapture
    val limitSeconds =
        appliedLimit(
                phase is RecordPhase.Recording || studioRecording != null,
                screenRecording,
                model.limit,
            )
            ?.inWholeSeconds
    val remainingSeconds = limitSeconds?.let { (it - liveSeconds).coerceAtLeast(0) }
    val readout =
        when (visualPhase) {
            RecorderVisualPhase.Countdown ->
                (countdown.remaining ?: serviceCountdownRemaining ?: countdownSeconds).toString()
            RecorderVisualPhase.Saved ->
                if (saved?.kind == CaptureMode.SCREENSHOT) frame
                else recordingClock(saved?.seconds ?: liveSeconds)
            RecorderVisualPhase.Live,
            RecorderVisualPhase.Paused ->
                if (limitSeconds != null) "$clock/${recordingClock(limitSeconds)}" else clock
            else -> if (captureMode == CaptureMode.SCREENSHOT) frame else recordingClock(0)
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
                when {
                    visualPhase == RecorderVisualPhase.Countdown ->
                        R.string.recorder_countdown_caption
                    visualPhase == RecorderVisualPhase.Saved && saved?.kind == CaptureMode.STUDIO ->
                        R.string.recorder_stopped_studio_caption
                    visualPhase == RecorderVisualPhase.Saved &&
                        saved?.kind == CaptureMode.SCREENSHOT ->
                        R.string.recorder_stopped_screenshot_caption
                    visualPhase == RecorderVisualPhase.Saved ->
                        R.string.recorder_stopped_instant_caption
                    captureMode == CaptureMode.STUDIO -> R.string.recorder_studio_caption
                    captureMode == CaptureMode.SCREENSHOT -> R.string.recorder_screenshot_caption
                    else -> R.string.recorder_instant_caption
                }
            )
        }
    val modeItems =
        CaptureMode.entries.map { option ->
            RecorderDialMode(
                id = option.name,
                title = stringResource(option.title),
                label = stringResource(option.shortTitle),
                enabled = open,
            )
        }
    val cameraOn =
        when {
            captureMode == CaptureMode.STUDIO -> studio.camera
            screenMode -> overlay.screenCamera
            cameraMode -> phase != RecordPhase.CameraDenied
            else -> false
        }
    val microphoneOn =
        when {
            studioRecording != null -> studioMicrophoneOn
            screenRecording != null -> screenMicrophoneOn
            captureMode == CaptureMode.STUDIO -> studio.microphone
            screenMode -> model.screenMicrophone && model.hasMicrophone
            cameraMode -> model.screenMicrophone && model.hasMicrophone
            else -> model.screenMicrophone && model.hasMicrophone
        }
    fun markSaved(kind: CaptureMode, seconds: Long) {
        savedCapture = SavedCapture(kind, seconds)
    }
    val shutter: () -> Unit = shutter@{
        when (captureMode) {
            CaptureMode.SCREENSHOT -> {
                if (screenshot.busy) return@shutter
                haptics.performHapticFeedback(HapticFeedbackType.ToggleOn)
                screenshot.onCapture()
            }
            CaptureMode.STUDIO -> {
                val recordingNow = studio.state is StudioRecordingState.Recording
                val cancelling = studio.state is StudioRecordingState.Counting
                if (cancelling) {
                    haptics.performHapticFeedback(HapticFeedbackType.ToggleOff)
                    onCancelCountdown()
                } else {
                    haptics.performHapticFeedback(
                        if (recordingNow) HapticFeedbackType.ToggleOff
                        else HapticFeedbackType.ToggleOn
                    )
                    if (recordingNow) markSaved(CaptureMode.STUDIO, liveSeconds)
                    studio.onRecord()
                }
            }
            CaptureMode.INSTANT -> {
                if (screenMode) {
                    val capturing = model.screen is ScreenRecordingState.Recording
                    val cancelling = model.screen is ScreenRecordingState.Counting
                    when {
                        cancelling -> {
                            haptics.performHapticFeedback(HapticFeedbackType.ToggleOff)
                            onCancelCountdown()
                        }
                        capturing -> {
                            haptics.performHapticFeedback(HapticFeedbackType.ToggleOff)
                            markSaved(CaptureMode.INSTANT, liveSeconds)
                            model.stopScreen()
                        }
                        else -> {
                            haptics.performHapticFeedback(HapticFeedbackType.ToggleOn)
                            startScreenRecording()
                        }
                    }
                } else {
                    val cancelling = countdown.remaining != null
                    when {
                        cancelling -> {
                            haptics.performHapticFeedback(HapticFeedbackType.ToggleOff)
                            onCancelCountdown()
                        }
                        model.isRecording -> {
                            haptics.performHapticFeedback(HapticFeedbackType.ToggleOff)
                            markSaved(CaptureMode.INSTANT, liveSeconds)
                            model.stop()
                        }
                        else -> {
                            haptics.performHapticFeedback(HapticFeedbackType.ToggleOn)
                            startCameraRecording()
                        }
                    }
                }
            }
        }
    }
    val notice =
        if (!cameraMode) {
            null
        } else {
            when (val current = phase) {
                RecordPhase.CameraDenied ->
                    RecorderNotice(
                        title = stringResource(R.string.recorder_camera_denied_title),
                        message = stringResource(R.string.recorder_camera_denied_message),
                        primary =
                            RecorderNoticeAction(stringResource(R.string.permission_camera_allow)) {
                                permissions.ask(RuntimeAppPermission.Camera) {
                                    refreshPermissions()
                                }
                            },
                        secondary =
                            RecorderNoticeAction(stringResource(R.string.recorder_use_screen)) {
                                onCancelCountdown()
                                capture.setInstantMode(RecordMode.SCREEN.name)
                                model.choose(RecordMode.SCREEN)
                            },
                    )
                is RecordPhase.Unavailable ->
                    RecorderNotice(
                        title = stringResource(R.string.recorder_camera_unavailable),
                        message = current.message,
                    )
                else -> null
            }
        }

    val pause: () -> Unit = {
        when {
            screenRecording != null -> ScreenRecordingService.togglePause(context)
            studioRecording != null -> StudioRecordingService.togglePause(context)
            model.isRecording -> model.toggleRecordingPause()
        }
    }
    val microphone: () -> Unit = mic@{
        if (visualPhase == RecorderVisualPhase.Live || visualPhase == RecorderVisualPhase.Paused) {
            when {
                screenRecording != null -> ScreenRecordingService.toggleMicrophone(context)
                studioRecording != null -> StudioRecordingService.toggleMicrophone(context)
                model.isRecording -> model.toggleScreenMicrophone()
            }
            return@mic
        }
        val askForMicrophone = {
            permissions.ask(RuntimeAppPermission.Microphone) { outcome ->
                model.updateMicrophonePermission(RuntimeAppPermission.Microphone.granted(context))
                if (outcome == PermissionOutcome.Granted && !model.screenMicrophone) {
                    model.toggleScreenMicrophone()
                }
            }
        }
        when {
            captureMode == CaptureMode.STUDIO -> studio.onToggleMicrophone()
            screenMode || cameraMode ->
                if (model.hasMicrophone) model.toggleScreenMicrophone() else askForMicrophone()
        }
    }
    val camera: () -> Unit = {
        when {
            captureMode == CaptureMode.STUDIO -> studio.onToggleCamera()
            cameraMode -> Unit
            else -> overlay.onToggleScreenCamera()
        }
    }
    val latest = coordinator.recent.firstOrNull()
    RecorderHome(
        modes = modeItems,
        mode = captureMode.name,
        onMode = { id ->
            CaptureMode.entries
                .firstOrNull { it.name == id }
                ?.let {
                    onCancelCountdown()
                    onCaptureMode(it)
                }
        },
        phase = visualPhase,
        readout = readout,
        caption = caption,
        clock = clock,
        microphoneOn = microphoneOn,
        cameraOn = cameraOn,
        cameraVisible = cameraMode || ((screenMode || captureMode == CaptureMode.STUDIO) && open),
        cameraInteractive =
            when (captureMode) {
                CaptureMode.STUDIO -> studio.state !is StudioRecordingState.Recording
                CaptureMode.SCREENSHOT -> false
                CaptureMode.INSTANT -> screenMode
            },
        readoutWarning = readoutWarning,
        accessoryVisible = open || (cameraMode && model.isRecording),
        shutterEnabled =
            when (captureMode) {
                CaptureMode.SCREENSHOT -> !screenshot.busy
                CaptureMode.STUDIO ->
                    studio.state is StudioRecordingState.Counting ||
                        studio.state != StudioRecordingState.Saving
                CaptureMode.INSTANT ->
                    if (screenMode) {
                        model.screen is ScreenRecordingState.Counting ||
                            model.screen != ScreenRecordingState.Saving
                    } else {
                        countdown.remaining != null ||
                            phase == RecordPhase.Ready ||
                            model.isRecording
                    }
            },
        screenshot = captureMode == CaptureMode.SCREENSHOT,
        saved = saved != null,
        latestCap = rememberLatestCap(session),
        onShutter = shutter,
        onPause = pause,
        onMicrophone = microphone,
        onCamera = camera,
        onLibrary = onOpenLibrary,
        onSettings = onOpenSettings,
        accountName = session.bootstrap?.user?.displayName.orEmpty(),
        accountImageUrl = session.bootstrap?.user?.imageUrl,
        notice = notice,
        preparing = cameraMode && phase == RecordPhase.Preparing,
        cameraPreview =
            when {
                cameraMode -> cameraPreview
                screenMode || captureMode == CaptureMode.STUDIO -> livePreview
                else -> null
            },
        dialAccessory =
            when {
                captureMode == CaptureMode.SCREENSHOT && open -> {
                    {
                        ScreenshotModePanel(
                            delay = screenshot.delay,
                            onDelay = screenshot.onDelay,
                            onImport = screenshot.onImport,
                        )
                    }
                }
                captureMode == CaptureMode.STUDIO && open ->
                    studio.lastProject?.let { id ->
                        { StudioResumeButton(onClick = { studio.onResume(id) }) }
                    }
                else -> null
            },
    ) {
        val cameraFlipVisible = cameraMode && cameraOn && (open || model.isRecording)
        if (instant && (open || cameraFlipVisible)) {
            Row(
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                if (open && captureMode == CaptureMode.INSTANT) {
                    ModePicker(
                        model.mode,
                        { mode ->
                            onCancelCountdown()
                            capture.setInstantMode(mode.name)
                            model.choose(mode)
                        },
                    )
                    if (screenMode && overlay.overlayOff) {
                        Chip(
                            icon = R.drawable.ic_picture_in_picture_alt,
                            label = stringResource(R.string.overlay_off),
                            role = Role.Button,
                            onClick = overlay.onTurnOnOverlay,
                        )
                    }
                }
                RecorderCameraFlipButton(
                    visible = cameraFlipVisible,
                    facingBack = model.facing == Facing.BACK,
                    enabled =
                        !model.isFlipping && (phase == RecordPhase.Ready || model.isRecording),
                    onClick = model::flip,
                )
            }
        }
    }
}

@Composable
internal fun ModePicker(
    mode: RecordMode,
    onChoose: (RecordMode) -> Unit,
    modifier: Modifier = Modifier,
) {
    val colors = CapTheme.colors
    Row(
        modifier
            .clip(CircleShape)
            .background(colors.quietFill)
            .border(1.dp, colors.hairline, CircleShape)
            .padding(3.dp),
        horizontalArrangement = Arrangement.spacedBy(2.dp),
    ) {
        for ((option, title) in
            listOf(
                RecordMode.CAMERA to R.string.recorder_mode_camera,
                RecordMode.SCREEN to R.string.recorder_mode_screen,
            )) {
            val chosen = option == mode
            Box(
                Modifier.heightIn(min = 34.dp)
                    .clip(CircleShape)
                    .background(if (chosen) colors.text else Color.Transparent)
                    .clickable(role = Role.Tab) { onChoose(option) }
                    .padding(horizontal = 12.dp, vertical = 6.dp)
                    .semantics(mergeDescendants = true) { selected = chosen },
                contentAlignment = Alignment.Center,
            ) {
                Text(
                    stringResource(title),
                    style = MaterialTheme.typography.labelLarge,
                    fontWeight = FontWeight.SemiBold,
                    color = if (chosen) colors.background else colors.text,
                )
            }
        }
    }
}

private data class SavedCapture(val kind: CaptureMode, val seconds: Long)

private const val SAVED_HOME_MILLIS = 6_000L

internal fun appliedLimit(
    cameraRecording: Boolean,
    screenRecording: ScreenRecordingState.Recording?,
    cameraLimit: Duration?,
): Duration? =
    when {
        screenRecording != null -> screenRecording.limit
        cameraRecording -> cameraLimit
        else -> null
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
private fun Viewfinder(recorder: CameraRecorder, modifier: Modifier) {
    CameraBubbleSurface(onSurface = recorder::setViewfinder, modifier = modifier)
}

@Composable
private fun MicrophoneChip(on: Boolean, onClick: () -> Unit) {
    Chip(
        icon = if (on) R.drawable.ic_graphic_eq else R.drawable.ic_mic_off,
        label =
            stringResource(
                if (on) R.string.recorder_microphone_on else R.string.recorder_microphone_off
            ),
        role = Role.Switch,
        onClick = onClick,
    )
}

@Composable
private fun Chip(@DrawableRes icon: Int, label: String, role: Role, onClick: () -> Unit) {
    val colors = CapTheme.colors
    Row(
        Modifier.height(40.dp)
            .clip(CircleShape)
            .background(colors.quietFill)
            .border(1.dp, colors.hairline, CircleShape)
            .clickable(role = role, onClick = onClick)
            .padding(horizontal = 14.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        Icon(
            painterResource(icon),
            contentDescription = null,
            modifier = Modifier.size(16.dp),
            tint = colors.text,
        )
        Text(
            label,
            style = MaterialTheme.typography.labelMedium,
            fontWeight = FontWeight.SemiBold,
            color = colors.text,
        )
    }
}
