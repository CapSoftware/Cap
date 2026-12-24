package so.cap.mobile.features.record

import android.content.ActivityNotFoundException
import android.provider.Settings
import android.view.Surface
import androidx.activity.compose.BackHandler
import androidx.activity.compose.LocalActivity
import androidx.activity.compose.ReportDrawn
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.PickVisualMediaRequest
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.saveable.Saver
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.keepScreenOn
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalResources
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.core.content.ContextCompat
import androidx.core.view.ViewCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LifecycleEventEffect
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.repeatOnLifecycle
import kotlin.time.Duration
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.drop
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import so.cap.kit.DeepLink
import so.cap.kit.OverlayPermissionFlow
import so.cap.kit.OverlayStep
import so.cap.kit.RecorderLaunchMode
import so.cap.media.VideoEncoderCapabilities
import so.cap.mobile.CapApplication
import so.cap.mobile.R
import so.cap.mobile.app.CapturePreferences
import so.cap.mobile.app.CaptureSelection
import so.cap.mobile.app.FirstRunPreferences
import so.cap.mobile.app.MadeKind
import so.cap.mobile.app.RecentRecording
import so.cap.mobile.app.RecorderSurfaceCenter
import so.cap.mobile.app.RecordingCoordinator
import so.cap.mobile.app.RecordingDefaults
import so.cap.mobile.app.ScreenshotProjects
import so.cap.mobile.app.SessionModel
import so.cap.mobile.app.SettingsPreferences
import so.cap.mobile.app.StudioProjects
import so.cap.mobile.app.Toast
import so.cap.mobile.app.madeTitle
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.features.permissions.PermissionContextSheet
import so.cap.mobile.features.permissions.PermissionOutcome
import so.cap.mobile.features.permissions.RuntimeAppPermission
import so.cap.mobile.features.permissions.RuntimePermissionPrimeSheet
import so.cap.mobile.features.permissions.granted
import so.cap.mobile.features.permissions.openOverlaySettings
import so.cap.mobile.features.permissions.rememberRuntimePermissionRequester
import so.cap.mobile.features.screenshot.importScreenshot
import so.cap.mobile.features.studio.news
import so.cap.mobile.services.AppStatusBar
import so.cap.mobile.services.LiveRecordings
import so.cap.mobile.services.RecorderSurfaceAvailability
import so.cap.mobile.services.RecordingKind
import so.cap.mobile.services.RecordingReadiness
import so.cap.mobile.services.ScreenCaptureConsent
import so.cap.mobile.services.ScreenInsetsProbe
import so.cap.mobile.services.ScreenRecordingService
import so.cap.mobile.services.ScreenRecordingState
import so.cap.mobile.services.ScreenshotService
import so.cap.mobile.services.ScreenshotState
import so.cap.mobile.services.SharedScreen
import so.cap.mobile.services.StudioRecordingService
import so.cap.mobile.services.StudioRecordingState

private val OverlayFlowSaver =
    Saver<OverlayPermissionFlow?, BooleanArray>(
        save = { flow -> flow?.let { booleanArrayOf(it.declined, it.inSettings) } },
        restore = { OverlayPermissionFlow(declined = it[0], inSettings = it[1]) },
    )

private val StudioRecordingState.isUnderWay
    get() =
        this is StudioRecordingState.Counting ||
            this is StudioRecordingState.Recording ||
            this == StudioRecordingState.Saving

private fun instantSource(saved: String?): RecordMode =
    if (saved == RecordMode.CAMERA.name) RecordMode.CAMERA else RecordMode.SCREEN

private fun loadedStart(
    settings: SettingsPreferences,
    capture: CapturePreferences,
): Pair<RecordingDefaults, CaptureSelection>? {
    val defaults = settings.loadedRecordingDefaults ?: return null
    return defaults to (capture.loadedSelection ?: return null)
}

/** The same choices as last time, which is what the recorder keeps, and straight into it. */
internal val RecordAgain = DeepLink.OpenRecorder(RecorderLaunchMode.INSTANT, start = true)

internal class RecorderLaunchRequests {
    class Request(val link: DeepLink.OpenRecorder) {
        var selection: CaptureSelection? = null
    }

    var pending by mutableStateOf<Request?>(null)
        private set

    private var awaitingCamera: Request? = null

    fun offer(link: DeepLink.OpenRecorder) {
        pending = Request(link)
    }

    fun consume(request: Request) {
        if (pending === request) pending = null
    }

    fun awaitCamera(request: Request) {
        if (awaitingCamera == null && pending === request) awaitingCamera = request
    }

    fun cameraResult(outcome: PermissionOutcome) {
        val request = awaitingCamera ?: return
        awaitingCamera = null
        if (outcome != PermissionOutcome.Granted) consume(request)
    }

    fun takeCameraStart(request: Request, phase: RecordPhase): Boolean {
        if (pending !== request) return false
        if (phase != RecordPhase.Ready && phase !is RecordPhase.Unavailable) return false
        consume(request)
        return phase == RecordPhase.Ready
    }
}

/** Where the next recording goes, when that is not the library itself. */
@Immutable internal class RecordFolder(val id: String, val name: String?)

@Composable
internal fun RecordScreen(
    session: SessionModel,
    coordinator: RecordingCoordinator,
    folder: RecordFolder?,
    onClearFolder: () -> Unit,
    capture: CapturePreferences,
    studioProjects: StudioProjects,
    screenshotProjects: ScreenshotProjects,
    settings: SettingsPreferences,
    firstRun: FirstRunPreferences,
    launches: RecorderLaunchRequests?,
    surfaces: RecorderSurfaceCenter,
    current: Boolean,
    onDark: (Boolean) -> Unit,
    onOpenSettings: () -> Unit,
    onOpenLibrary: () -> Unit,
    onOpenCap: (String) -> Unit,
    onOpenStudio: (String) -> Unit,
    onOpenScreenshot: (String) -> Unit,
    failedRecordings: List<RecentRecording>,
    onOpenFailedRecording: (jobId: String) -> Unit,
    onCloseResult: () -> Unit,
) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val initial by
        produceState(remember { loadedStart(settings, capture) }, settings, capture) {
            if (value == null) value = settings.recordingDefaults() to capture.selection()
        }
    val (defaults, selection) = initial ?: return
    ReportDrawn()
    val countdown = remember(scope) { RecordingCountdown(scope) }
    val cancelCountdown: () -> Unit = {
        countdown.cancel()
        ScreenRecordingService.cancelCountdown(context)
        StudioRecordingService.cancelCountdown(context)
    }
    var captureMode by rememberSaveable {
        mutableStateOf(
            CaptureMode.entries.firstOrNull { it.name == selection.mode } ?: CaptureMode.INSTANT
        )
    }
    val chooseMode: (CaptureMode) -> Unit = { mode ->
        cancelCountdown()
        captureMode = mode
        capture.setMode(mode.name)
    }
    var studioCamera by rememberSaveable { mutableStateOf(defaults.cameraOn) }
    var studioMicrophone by rememberSaveable { mutableStateOf(defaults.microphoneOn) }
    var screenCamera by rememberSaveable {
        mutableStateOf(defaults.cameraOn && RuntimeAppPermission.Camera.granted(context))
    }
    var oneApp by rememberSaveable {
        mutableStateOf(selection.oneApp && SharedScreen.canBeOneApp)
    }
    fun shared() = if (oneApp) SharedScreen.ONE_APP else SharedScreen.WHOLE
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
    var delaySeconds by remember(defaults) { mutableIntStateOf(defaults.countdownSeconds) }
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
                    countdownSeconds = delaySeconds,
                    oneApp = oneApp,
                )
            }
        }
    var lastProject by remember { mutableStateOf<String?>(null) }
    val exporting by remember {
        val exports = (context.applicationContext as CapApplication).services.studioExports
        exports.state.map { it?.news() }.distinctUntilChanged()
    }
        .collectAsState(null)
    LaunchedEffect(captureMode, studio) {
        if (captureMode != CaptureMode.STUDIO) return@LaunchedEffect
        lastProject = withContext(Dispatchers.IO) { studioProjects.all().firstOrNull()?.id }
    }
    val lastScreenshot = rememberLastScreenshot(screenshotProjects)
    val model =
        remember(defaults, selection) {
            RecordModel(
                    session,
                    coordinator.recordings,
                    coordinator,
                    folder?.id,
                    scope,
                    title = { context.madeTitle(MadeKind.Camera) },
                    defaults = defaults,
                    capVideoFrameRate = VideoEncoderCapabilities::capFrameRate,
                    initialScreen = ScreenRecordingService.current.value,
                )
                .apply {
                    if (screen == ScreenRecordingState.Idle)
                        choose(instantSource(selection.instantMode))
                }
        }
    val recorder = remember {
        CameraRecorder(context.applicationContext, model, coordinator.recordings)
    }
    SideEffect { model.folderId = folder?.id }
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
                    camera = screenCamera && !oneApp,
                    overlay = withOverlay,
                    folderId = folder?.id,
                    quality = defaults.quality,
                    framesPerSecond = defaults.framesPerSecond,
                    countdownSeconds = delaySeconds,
                    oneApp = oneApp,
                )
            }
        }
    LaunchedEffect(studio, model.screen) {
        if (studio != StudioRecordingState.Idle || model.screen != ScreenRecordingState.Idle) {
            captureStarting = false
            firstRun.setRecorded(true)
        }
    }
    LaunchedEffect(captureStarting) {
        if (!captureStarting) return@LaunchedEffect
        LiveRecordings.current
            .combine(LiveRecordings.blocked) { live, refused ->
                live != null || refused != null
            }
            .first { it }
        LiveRecordings.current.first { it == null }
        captureStarting = false
    }
    fun proceed(step: OverlayStep) {
        when (step) {
            OverlayStep.Explain -> overlaySheet = true
            OverlayStep.OpenSettings -> {
                overlaySheet = false
                overlayInSettings = true
                coordinator.pendingOverlayMode = overlayFor
                try {
                    openOverlaySettings(context)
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
                    CaptureMode.INSTANT -> consent.launch(shared())
                    CaptureMode.STUDIO -> studioConsent.launch(shared())
                    else -> Unit
                }
                overlayFor = null
            }
        }
    }
    val resources = LocalResources.current
    val askForOverlay: (CaptureMode?) -> Unit = { mode ->
        scope.launch {
            val kind =
                when (mode) {
                    CaptureMode.INSTANT -> RecordingKind.INSTANT
                    CaptureMode.STUDIO -> RecordingKind.STUDIO
                    else -> null
                }
            val blocker = kind?.let { RecordingReadiness.obstacle(context, it) }
            if (blocker != null) {
                session.toasts.show(
                    resources.getString(blocker.message),
                    CapIcons.Warning,
                    Toast.Style.Error,
                )
                return@launch
            }
            val flow =
                OverlayPermissionFlow(
                    declined =
                        mode != null && (!firstRun.hasRecorded() || capture.overlayDeclined.first())
                )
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
    val permissions = rememberRuntimePermissionRequester(firstRun)
    LaunchedEffect(model) {
        model.screenCommands.collect { command ->
            when (command) {
                ScreenCommand.AskConsent ->
                    permissions.askOnce(RuntimeAppPermission.Notifications) { outcome ->
                        if (outcome != PermissionOutcome.Cancelled)
                            askForOverlay(CaptureMode.INSTANT)
                    }
                ScreenCommand.Stop -> ScreenRecordingService.stop(context)
            }
        }
    }
    LaunchedEffect(model) { ScreenRecordingService.current.collect(model::screenChanged) }
    ExplainEndings(
        session,
        coordinator,
        spoken = captureMode == CaptureMode.INSTANT && model.mode == RecordMode.CAMERA,
    )
    // A recording can also start from the tile, the widget or a notice, in a mode of its own.
    val running =
        when {
            studio.isUnderWay -> CaptureMode.STUDIO
            model.screen != ScreenRecordingState.Idle -> CaptureMode.INSTANT
            else -> null
        }
    LaunchedEffect(running) { if (running != null) captureMode = running }
    val countingDown =
        countdown.endsAtMillis != null ||
            model.screen is ScreenRecordingState.Counting ||
            studio is StudioRecordingState.Counting
    var cameraPrimeShown by rememberSaveable { mutableStateOf(false) }
    val refreshPermissions = {
        if (captureMode == CaptureMode.INSTANT) {
            model.prepare(
                RuntimeAppPermission.Camera.granted(context),
                RuntimeAppPermission.Microphone.granted(context),
            )
        }
    }
    val askForCamera = {
        cameraPrimeShown = true
        permissions.ask(RuntimeAppPermission.Camera) { outcome ->
            launches?.cameraResult(outcome)
            refreshPermissions()
        }
    }
    LifecycleEventEffect(Lifecycle.Event.ON_START) { refreshPermissions() }
    LaunchedEffect(model, cameraGranted) { refreshPermissions() }
    LaunchedEffect(model.phase, model.mode, captureMode) {
        if (
            captureMode == CaptureMode.INSTANT &&
                model.mode == RecordMode.CAMERA &&
                model.phase == RecordPhase.CameraDenied &&
                launches?.pending?.link?.start != true &&
                !cameraPrimeShown &&
                permissions.prime == null
        ) {
            askForCamera()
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
    var wholePage by rememberSaveable { mutableStateOf(false) }
    val screenshot by ScreenshotService.current.collectAsState()
    val screenshotConsent =
        rememberLauncherForActivityResult(ScreenCaptureConsent()) { granted ->
            if (granted != null) {
                ScreenshotService.start(
                    context,
                    granted,
                    maxOf(delaySeconds, SHORTEST_SCREENSHOT_DELAY),
                    statusBar(),
                    wholePage,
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
                        CapIcons.Warning,
                        Toast.Style.Error,
                    )
                }
            }
        }
    val recording = model.isRecording
    // The recording can begin while Android's question is still fading, so what is under it must be
    // the recording's own screen by then.
    val launching = captureStarting && delaySeconds == 0
    val underWay =
        countingDown ||
            launching ||
            model.isRecording ||
            model.screen is ScreenRecordingState.Recording ||
            studio is StudioRecordingState.Recording
    val recorderDark = CapTheme.isDark || underWay
    val showDark by rememberUpdatedState(onDark)
    DisposableEffect(recorderDark) {
        showDark(recorderDark)
        onDispose { showDark(false) }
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
        val begin: () -> Unit = { countdown.start(delaySeconds) { model.record() } }
        if (model.screenMicrophone && !model.hasMicrophone) {
            permissions.askUnlessRefused(RuntimeAppPermission.Microphone) { outcome ->
                model.updateMicrophonePermission(RuntimeAppPermission.Microphone.granted(context))
                if (outcome != PermissionOutcome.Cancelled) begin()
            }
        } else {
            begin()
        }
    }
    val startScreenRecording = {
        val askCamera: () -> Unit = {
            if (screenCamera && !oneApp && !RuntimeAppPermission.Camera.granted(context)) {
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
            permissions.askUnlessRefused(RuntimeAppPermission.Microphone) { outcome ->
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
            permissions.askUnlessRefused(RuntimeAppPermission.Microphone) { outcome ->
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
    // The widget, tile and shortcuts record with what was chosen here last.
    val chooseCamera = { on: Boolean ->
        studioCamera = on
        screenCamera = on
        settings.setRecordingCameraOn(on)
    }
    val chooseMicrophone = { on: Boolean ->
        studioMicrophone = on
        model.updateMicrophonePermission(RuntimeAppPermission.Microphone.granted(context))
        if (model.screenMicrophone != on) model.toggleScreenMicrophone()
        settings.setRecordingMicrophoneOn(on)
    }
    val toggleStudioCamera = camera@{
        if (studio is StudioRecordingState.Recording) return@camera
        cameraGranted = RuntimeAppPermission.Camera.granted(context)
        if (studioCamera && cameraGranted) {
            chooseCamera(false)
        } else if (cameraGranted) {
            chooseCamera(true)
        } else {
            permissions.ask(RuntimeAppPermission.Camera) { outcome ->
                cameraGranted = RuntimeAppPermission.Camera.granted(context)
                if (outcome == PermissionOutcome.Granted) chooseCamera(true)
            }
        }
    }
    val toggleStudioMicrophone = {
        val granted = RuntimeAppPermission.Microphone.granted(context)
        if (studioMicrophone && !permissions.wasRefused(RuntimeAppPermission.Microphone)) {
            chooseMicrophone(false)
        } else if (granted) {
            chooseMicrophone(true)
        } else {
            permissions.ask(RuntimeAppPermission.Microphone) { outcome ->
                if (outcome == PermissionOutcome.Granted) chooseMicrophone(true)
            }
        }
    }
    val toggleScreenCamera = {
        cameraGranted = RuntimeAppPermission.Camera.granted(context)
        if (screenCamera && cameraGranted) {
            chooseCamera(false)
        } else if (cameraGranted) {
            chooseCamera(true)
        } else {
            permissions.ask(RuntimeAppPermission.Camera) { outcome ->
                cameraGranted = RuntimeAppPermission.Camera.granted(context)
                if (outcome == PermissionOutcome.Granted) chooseCamera(true)
            }
        }
    }

    val request = launches?.pending
    LaunchedEffect(
        request,
        permissions.prime?.permission,
        model.phase,
        model.mode,
        model.screen,
        captureMode,
        studio,
        screenshot,
        countdown.remaining,
    ) {
        if (launches == null || request == null) return@LaunchedEffect
        val handled = launches::consume
        val saved = request.selection ?: capture.selection().also { request.selection = it }
        if (launches.pending !== request) return@LaunchedEffect
        val requested =
            request.link.mode ?: recorderLaunchMode(saved.mode) ?: RecorderLaunchMode.INSTANT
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
        if (!request.link.start || surfaces.state.value.active != null || captureStarting) {
            handled(request)
            return@LaunchedEffect
        }
        when (target) {
            RecorderLaunchMode.INSTANT -> {
                val recordMode = instantSource(saved.instantMode)
                if (model.mode != recordMode) {
                    model.choose(recordMode)
                    return@LaunchedEffect
                }
                when (recordMode) {
                    RecordMode.CAMERA -> {
                        if (model.phase == RecordPhase.CameraDenied) {
                            val prime = permissions.prime
                            if (prime != null && prime.permission != RuntimeAppPermission.Camera)
                                return@LaunchedEffect
                            launches.awaitCamera(request)
                            if (prime == null) askForCamera()
                        } else if (
                            permissions.prime == null &&
                                launches.takeCameraStart(request, model.phase)
                        ) {
                            startCameraRecording()
                        }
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
                if (screenshot == ScreenshotState.Idle) screenshotConsent.launch(SharedScreen.WHOLE)
                handled(request)
            }
        }
    }

    val live by LiveRecordings.current.collectAsState()
    val still = animationsAreOff()
    key(recordingsEndedAway()) {
        val motion = remember { StageMotion(StageForm.Dial) }
        RecorderNight(recorderDark, still, { motion.space?.seat?.center?.plus(motion.origin) }) {
            if (confirmingDiscard) {
                DiscardRecordingSheet(
                    stringResource(R.string.recorder_discard_message),
                    onDismiss = { confirmingDiscard = false },
                    onDiscard = { model.discard() },
                )
            }
            Box(
                Modifier.fillMaxSize()
                    .leavesNoRecordingBehind(underWay || live != null)
                    .then(if (recording) Modifier.keepScreenOn() else Modifier),
                contentAlignment = Alignment.Center,
            ) {
                RecorderControls(
                    model = model,
                    coordinator = coordinator,
                    session = session,
                    captureMode = running ?: captureMode,
                    folder = folder?.name,
                    onClearFolder = onClearFolder,
                    onCaptureMode = chooseMode,
                    motion = motion,
                    countdown = countdown,
                    delaySeconds = delaySeconds,
                    onDelay = {
                        delaySeconds = it
                        settings.setRecordingCountdownSeconds(it)
                    },
                    onCancelCountdown = cancelCountdown,
                    studio =
                        StudioControls(
                            state = studio,
                            camera = studioCamera && cameraGranted,
                            microphone =
                                studioMicrophone &&
                                    !permissions.wasRefused(RuntimeAppPermission.Microphone),
                            lastProject = lastProject,
                            export = exporting,
                            onToggleCamera = toggleStudioCamera,
                            onToggleMicrophone = toggleStudioMicrophone,
                            onRecord = startStudioCapture,
                            onResume = onOpenStudio,
                        ),
                    screenshot =
                        ScreenshotControls(
                            busy = importing || screenshot != ScreenshotState.Idle,
                            last = lastScreenshot,
                            wholePage = wholePage,
                            onWholePage = { wholePage = it },
                            onCapture = { screenshotConsent.launch(SharedScreen.WHOLE) },
                            onImport = {
                                screenshotPicker.launch(
                                    PickVisualMediaRequest(
                                        ActivityResultContracts.PickVisualMedia.ImageOnly
                                    )
                                )
                            },
                            onResume = onOpenScreenshot,
                        ),
                    overlay =
                        OverlayControls(
                            // Android leaves everything but the app out, the floating camera too.
                            screenCamera = if (oneApp) null else screenCamera && cameraGranted,
                            floats = overlayGranted,
                            overlayOff = !overlayGranted && firstRun.hasRecorded(),
                            onToggleScreenCamera = toggleScreenCamera,
                            onTurnOnOverlay = { askForOverlay(null) },
                        ),
                    onMicrophone = chooseMicrophone,
                    capture = capture,
                    firstRun = firstRun,
                    permissions = permissions,
                    askForCamera = askForCamera,
                    refreshPermissions = refreshPermissions,
                    startCameraRecording = startCameraRecording,
                    startScreenRecording = startScreenRecording,
                    onConfirmCameraDiscard = close,
                    onOpenSettings = onOpenSettings,
                    onOpenLibrary = onOpenLibrary,
                    onOpenCap = onOpenCap,
                    failedRecordings = failedRecordings,
                    onOpenFailedRecording = onOpenFailedRecording,
                    onCloseResult = onCloseResult,
                    oneApp = oneApp,
                    onOneApp = {
                        oneApp = it
                        capture.setOneApp(it)
                    },
                    onRecordAgain = {
                        coordinator.dismissAfter()
                        launches?.offer(RecordAgain)
                    },
                    current = current,
                    starting = captureStarting || importing,
                    launching = launching,
                    finder = { modifier -> Viewfinder(recorder, modifier) },
                    preview = { modifier ->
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
            val prime = permissions.prime
            if (
                prime?.permission == RuntimeAppPermission.Camera &&
                    !prime.permanentlyDenied &&
                    captureMode == CaptureMode.INSTANT &&
                    model.mode == RecordMode.CAMERA
            ) {
                PermissionContextSheet(
                    title = stringResource(R.string.permission_camera_title),
                    detail = stringResource(R.string.recorder_camera_denied_message),
                    action = stringResource(R.string.permission_camera_allow),
                    onAllow = permissions::allow,
                    onNotNow = permissions::notNow,
                    onDismiss = permissions::dismiss,
                )
            } else {
                RuntimePermissionPrimeSheet(permissions)
            }
        }
    }
}

/**
 * Says why a recording stopped by itself or never began, once, when Cap is next in front. The
 * finished page says it for a recording that was kept.
 */
@Composable
private fun ExplainEndings(
    session: SessionModel,
    coordinator: RecordingCoordinator,
    spoken: Boolean,
) {
    val owner = LocalLifecycleOwner.current
    val resources = LocalResources.current
    val alreadySpoken by rememberUpdatedState(spoken)
    LaunchedEffect(owner, session) {
        owner.repeatOnLifecycle(Lifecycle.State.RESUMED) {
            launch {
                LiveRecordings.ended.collect { ended ->
                    val message = ended?.end?.message ?: return@collect
                    LiveRecordings.seen()
                    if (ended.kind == RecordingKind.CAMERA) return@collect
                    if (coordinator.afterItem()?.cut != null) return@collect
                    session.toasts.show(
                        resources.getString(message),
                        CapIcons.Record,
                        Toast.Style.Info,
                    )
                }
            }
            LiveRecordings.blocked.collect { blocker ->
                if (blocker == null) return@collect
                LiveRecordings.seen()
                if (!alreadySpoken)
                    session.toasts.show(
                        resources.getString(blocker.message),
                        CapIcons.Warning,
                        Toast.Style.Error,
                    )
            }
        }
    }
}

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
private fun Viewfinder(recorder: CameraRecorder, modifier: Modifier) {
    val name = stringResource(R.string.record_camera_preview)
    CameraBubbleSurface(
        onSurface = recorder::setViewfinder,
        modifier = modifier.semantics { contentDescription = name },
    )
}
