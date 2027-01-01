package so.cap.mobile.features.record

import androidx.activity.compose.BackHandler
import androidx.activity.compose.LocalActivity
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.DropdownMenu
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
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.keepScreenOn
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.unit.dp
import androidx.core.content.ContextCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LifecycleEventEffect
import kotlin.time.Duration
import kotlinx.coroutines.delay
import so.cap.kit.DeepLink
import so.cap.kit.RecorderLaunchMode
import so.cap.media.CameraCapture.Facing
import so.cap.media.VideoEncoderCapabilities
import so.cap.mobile.R
import so.cap.mobile.app.CapturePreferences
import so.cap.mobile.app.CaptureSelection
import so.cap.mobile.app.FirstRunPreferences
import so.cap.mobile.app.RecentRecording
import so.cap.mobile.app.RecorderSurfaceCenter
import so.cap.mobile.app.RecordingCoordinator
import so.cap.mobile.app.RecordingDefaults
import so.cap.mobile.app.SessionModel
import so.cap.mobile.app.SettingsPreferences
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.features.permissions.PermissionContextSheet
import so.cap.mobile.features.permissions.PermissionOutcome
import so.cap.mobile.features.permissions.RuntimeAppPermission
import so.cap.mobile.features.permissions.RuntimePermissionPrimeSheet
import so.cap.mobile.features.permissions.granted
import so.cap.mobile.features.permissions.rememberRuntimePermissionRequester
import so.cap.mobile.services.RecorderSurfaceAvailability
import so.cap.mobile.services.ScreenCaptureConsent
import so.cap.mobile.services.ScreenRecordingService
import so.cap.mobile.services.ScreenRecordingState

private fun instantSource(saved: String?): RecordMode =
    if (saved == RecordMode.CAMERA.name) RecordMode.CAMERA else RecordMode.SCREEN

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

@Composable
internal fun RecordScreen(
    session: SessionModel,
    coordinator: RecordingCoordinator,
    folderId: String?,
    settings: SettingsPreferences,
    firstRun: FirstRunPreferences,
    launches: RecorderLaunchRequests?,
    capture: CapturePreferences,
    surfaces: RecorderSurfaceCenter,
    onOpenSettings: () -> Unit,
    onOpenLibrary: () -> Unit,
    onOpenCap: (String) -> Unit,
    failedRecordings: List<RecentRecording>,
    onOpenFailedRecording: (jobId: String) -> Unit,
) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val initial by
        produceState<Pair<RecordingDefaults, CaptureSelection>?>(null, settings, capture) {
            value = settings.recordingDefaults() to capture.selection()
        }
    val (defaults, selection) = initial ?: return
    val countdown = remember(scope) { RecordingCountdown(scope) }
    val cancelCountdown: () -> Unit = {
        countdown.cancel()
        ScreenRecordingService.cancelCountdown(context)
    }
    val model =
        remember(defaults, selection) {
            RecordModel(
                    session,
                    coordinator.recordings,
                    coordinator,
                    folderId,
                    scope,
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
    LaunchedEffect(model) { model.commands.collect(recorder::execute) }
    val consent =
        rememberLauncherForActivityResult(ScreenCaptureConsent()) { granted ->
            if (
                granted != null &&
                    model.mode == RecordMode.SCREEN &&
                    model.screen == ScreenRecordingState.Idle
            ) {
                ScreenRecordingService.start(
                    context,
                    granted,
                    model.screenMicrophone,
                    folderId = folderId,
                    quality = defaults.quality,
                    framesPerSecond = defaults.framesPerSecond,
                    countdownSeconds = defaults.countdownSeconds,
                )
            }
        }
    val permissions = rememberRuntimePermissionRequester(firstRun)
    LaunchedEffect(model) {
        model.screenCommands.collect { command ->
            when (command) {
                ScreenCommand.AskConsent ->
                    permissions.ask(RuntimeAppPermission.Notifications) { outcome ->
                        if (outcome != PermissionOutcome.Cancelled) consent.launch(Unit)
                    }
                ScreenCommand.Stop -> ScreenRecordingService.stop(context)
            }
        }
    }
    LaunchedEffect(model) { ScreenRecordingService.current.collect(model::screenChanged) }
    val countingDown = countdown.remaining != null || model.screen is ScreenRecordingState.Counting
    var cameraPrimeShown by rememberSaveable { mutableStateOf(false) }
    val refreshPermissions = {
        model.prepare(
            RuntimeAppPermission.Camera.granted(context),
            RuntimeAppPermission.Microphone.granted(context),
        )
    }
    val askForCamera = {
        cameraPrimeShown = true
        permissions.ask(RuntimeAppPermission.Camera) { outcome ->
            launches?.cameraResult(outcome)
            refreshPermissions()
        }
    }
    LifecycleEventEffect(Lifecycle.Event.ON_START) { refreshPermissions() }
    LaunchedEffect(model) { refreshPermissions() }
    LaunchedEffect(model.phase, model.mode) {
        if (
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
    val recording = model.isRecording
    val recorderDark =
        CapTheme.isDark ||
            countingDown ||
            model.isRecording ||
            model.screen is ScreenRecordingState.Recording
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

    val request = launches?.pending
    LaunchedEffect(
        request,
        permissions.prime?.permission,
        model.phase,
        model.mode,
        model.screen,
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
            countdown.remaining != null || model.screen is ScreenRecordingState.Counting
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
            RecorderLaunchMode.STUDIO,
            RecorderLaunchMode.SCREENSHOT -> handled(request)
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
            Controls(
                model,
                coordinator,
                close,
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
                askForCamera,
                refreshPermissions,
                uploadRecovery =
                    if (
                        failedRecordings.isNotEmpty() &&
                            !countingDown &&
                            !model.isRecording &&
                            phase != RecordPhase.Finishing &&
                            model.screen == ScreenRecordingState.Idle &&
                            coordinator.afterItem() == null
                    ) {
                        { FailedRecordingsButton(failedRecordings, onOpenFailedRecording) }
                    } else null,
                cameraPreview = { modifier -> Viewfinder(recorder, modifier) },
            )
        }
        val prime = permissions.prime
        if (
            prime?.permission == RuntimeAppPermission.Camera &&
                !prime.permanentlyDenied &&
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

private const val FREE_LIMIT_WARNING_SECONDS = 30L

@Composable
private fun Controls(
    model: RecordModel,
    coordinator: RecordingCoordinator,
    onConfirmCameraDiscard: () -> Unit,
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
    askForCamera: () -> Unit,
    refreshPermissions: () -> Unit,
    uploadRecovery: (@Composable () -> Unit)?,
    cameraPreview: (@Composable (Modifier) -> Unit)?,
) {
    val haptics = LocalHapticFeedback.current
    val context = LocalContext.current
    val phase = model.phase
    val finishing = phase == RecordPhase.Finishing
    val screenRecording = model.screen as? ScreenRecordingState.Recording
    val screenMicrophoneOn by ScreenRecordingService.microphoneOn.collectAsState()
    val counting = countdown.remaining != null || model.screen is ScreenRecordingState.Counting
    val serviceCountdown = (model.screen as? ScreenRecordingState.Counting)?.recordingAt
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
        if (savedCapture != null && settled && afterItem == null) {
            savedCapture = null
        }
    }
    val visualPhase =
        when {
            counting -> RecorderVisualPhase.Countdown
            screenRecording != null ->
                if (screenRecording.paused) RecorderVisualPhase.Paused else RecorderVisualPhase.Live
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
    val cameraMode = model.mode == RecordMode.CAMERA
    val screenMode = model.mode == RecordMode.SCREEN
    val liveSeconds = ticking.let {
        when {
            screenRecording != null -> screenRecording.elapsed(System.currentTimeMillis()) / 1000
            phase is RecordPhase.Recording -> phase.elapsedNow().inWholeSeconds
            else -> 0L
        }
    }
    val clock = recordingClock(liveSeconds)
    val saved = savedCapture
    val limitSeconds =
        appliedLimit(
                phase is RecordPhase.Recording,
                screenRecording,
                model.limit,
            )
            ?.inWholeSeconds
    val remainingSeconds = limitSeconds?.let { (it - liveSeconds).coerceAtLeast(0) }
    val dialSeconds =
        when (visualPhase) {
            RecorderVisualPhase.Countdown ->
                (countdown.remaining ?: serviceCountdownRemaining ?: countdownSeconds).toLong()
            RecorderVisualPhase.Saved -> saved?.seconds ?: liveSeconds
            RecorderVisualPhase.Live,
            RecorderVisualPhase.Paused -> liveSeconds
            RecorderVisualPhase.Idle -> 0L
        }
    val readout =
        when (visualPhase) {
            RecorderVisualPhase.Countdown -> dialSeconds.toString()
            RecorderVisualPhase.Live,
            RecorderVisualPhase.Paused ->
                if (limitSeconds != null) "$clock/${recordingClock(limitSeconds)}" else clock
            else -> recordingClock(dialSeconds)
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
                    visualPhase == RecorderVisualPhase.Live -> R.string.recorder_recording
                    visualPhase == RecorderVisualPhase.Paused -> R.string.record_paused
                    visualPhase == RecorderVisualPhase.Countdown ->
                        R.string.recorder_countdown_caption
                    visualPhase == RecorderVisualPhase.Saved ->
                        R.string.recorder_stopped_instant_caption
                    else -> R.string.recorder_instant_caption
                }
            )
        }
    val modeItems =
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
        cameraMode &&
            (phase == RecordPhase.Ready ||
                phase is RecordPhase.Recording ||
                phase == RecordPhase.Finishing)
    val microphoneOn = if (screenRecording != null) screenMicrophoneOn else model.cameraMicrophoneOn
    val shutter: () -> Unit = {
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
                    savedCapture = SavedCapture(liveSeconds)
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
    val notice =
        if (!cameraMode || permissions.prime?.permission == RuntimeAppPermission.Camera) {
            null
        } else {
            when (val current = phase) {
                RecordPhase.CameraDenied ->
                    RecorderNotice(
                        title = stringResource(R.string.recorder_camera_denied_title),
                        message = stringResource(R.string.recorder_camera_denied_message),
                        primary =
                            RecorderNoticeAction(
                                stringResource(R.string.permission_camera_allow),
                                askForCamera,
                            ),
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
                        primary =
                            RecorderNoticeAction(
                                stringResource(R.string.after_try_again),
                                refreshPermissions,
                            ),
                    )
                else -> null
            }
        }

    val pause: () -> Unit = {
        when {
            screenRecording != null -> ScreenRecordingService.togglePause(context)
            model.isRecording -> model.toggleRecordingPause()
        }
    }
    val microphone: () -> Unit = mic@{
        if (visualPhase == RecorderVisualPhase.Live || visualPhase == RecorderVisualPhase.Paused) {
            when {
                screenRecording != null -> ScreenRecordingService.toggleMicrophone(context)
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
        if (model.hasMicrophone) model.toggleScreenMicrophone() else askForMicrophone()
    }
    RecorderHome(
        modes = modeItems,
        mode = "INSTANT",
        onMode = {},
        phase = visualPhase,
        readout = readout,
        cameraRecording = model.isRecording,
        dialSeconds = dialSeconds,
        shutterTitle =
            stringResource(
                when {
                    finishing || model.screen == ScreenRecordingState.Saving ->
                        R.string.record_saving
                    cameraMode -> R.string.record_from_camera
                    else -> R.string.record_from_screen
                }
            ),
        caption = caption,
        clock = clock,
        microphoneOn = microphoneOn,
        cameraOn = cameraOn,
        cameraVisible = cameraMode,
        cameraInteractive = false,
        readoutWarning = readoutWarning,
        accessoryVisible = open || (cameraMode && model.isRecording),
        shutterEnabled =
            if (screenMode) {
                model.screen is ScreenRecordingState.Counting ||
                    model.screen != ScreenRecordingState.Saving
            } else {
                countdown.remaining != null || phase == RecordPhase.Ready || model.isRecording
            },
        screenshot = false,
        saved = saved != null,
        latestCap = rememberLatestCap(session),
        onShutter = shutter,
        onConfirmCameraDiscard =
            if (cameraMode && model.isRecording) onConfirmCameraDiscard else null,
        onPause = pause,
        onMicrophone = microphone,
        onCamera = {},
        onLibrary = onOpenLibrary,
        onSettings = onOpenSettings,
        uploadRecovery = uploadRecovery,
        accountName = session.bootstrap?.user?.displayName.orEmpty(),
        notice = notice,
        preparing = cameraMode && phase == RecordPhase.Preparing,
        cameraPreview = if (cameraMode) cameraPreview else null,
        source = {
            RecordingSource(model.mode) { mode ->
                onCancelCountdown()
                capture.setInstantMode(mode.name)
                model.choose(mode)
            }
        },
    ) {
        RecorderCameraFlipButton(
            visible = cameraMode && cameraOn && (open || model.isRecording),
            facingBack = model.facing == Facing.BACK,
            enabled = !model.isFlipping && (phase == RecordPhase.Ready || model.isRecording),
            onClick = model::flip,
        )
    }
}

@Composable
private fun RecordingSource(mode: RecordMode, onChoose: (RecordMode) -> Unit) {
    var expanded by rememberSaveable { mutableStateOf(false) }
    val camera = mode == RecordMode.CAMERA
    val selected =
        stringResource(if (camera) R.string.recorder_mode_camera else R.string.recorder_mode_screen)
    val colors = CapTheme.colors
    Box {
        RecorderRow(
            stringResource(R.string.record_source),
            modifier =
                Modifier.clip(RoundedCornerShape(12.dp)).testTag("recording-source").clickable(
                    role = Role.Button
                ) {
                    expanded = true
                },
            leading = {
                RecorderIcon(if (camera) R.drawable.ic_photo_camera else R.drawable.ic_smartphone)
            },
        ) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(6.dp),
            ) {
                Text(selected, style = CapType.control, color = colors.link)
                RecorderIcon(R.drawable.ic_cap_chevron_down, colors.link)
            }
        }
        DropdownMenu(
            expanded = expanded,
            onDismissRequest = { expanded = false },
            containerColor = colors.canvas,
        ) {
            ModePicker(
                mode,
                onChoose = {
                    expanded = false
                    onChoose(it)
                },
            )
        }
    }
    RecorderDivider()
}

@Composable
internal fun ModePicker(
    mode: RecordMode,
    onChoose: (RecordMode) -> Unit,
    modifier: Modifier = Modifier,
) {
    val colors = CapTheme.colors
    Column(modifier.selectableGroup()) {
        for ((option, title) in
            listOf(
                RecordMode.CAMERA to R.string.recorder_mode_camera,
                RecordMode.SCREEN to R.string.recorder_mode_screen,
            )) {
            val chosen = option == mode
            Row(
                Modifier.widthIn(min = 180.dp)
                    .heightIn(min = CapTheme.touchTarget)
                    .testTag("source-${option.name}")
                    .selectable(chosen, role = Role.RadioButton) { onChoose(option) }
                    .padding(horizontal = 16.dp, vertical = 8.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                Text(
                    stringResource(title),
                    style = CapType.control,
                    color = if (chosen) colors.link else colors.onCanvas,
                )
                if (chosen) RecorderIcon(R.drawable.ic_cap_check, colors.link)
            }
        }
    }
}

private data class SavedCapture(val seconds: Long)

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
