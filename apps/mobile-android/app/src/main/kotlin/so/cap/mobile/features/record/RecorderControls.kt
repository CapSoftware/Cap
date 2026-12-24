package so.cap.mobile.features.record

import android.content.Context
import androidx.activity.compose.BackHandler
import androidx.compose.animation.core.withInfiniteAnimationFrameMillis
import androidx.compose.foundation.layout.Column
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalResources
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.repeatOnLifecycle
import kotlin.time.Duration.Companion.seconds
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.awaitCancellation
import kotlinx.coroutines.withContext
import so.cap.kit.SoundLevel
import so.cap.media.AudioSource
import so.cap.media.CameraCapture.Facing
import so.cap.media.MicrophoneCapture
import so.cap.mobile.R
import so.cap.mobile.app.CapturePreferences
import so.cap.mobile.app.FirstRunPreferences
import so.cap.mobile.app.RecentRecording
import so.cap.mobile.app.RecordingCoordinator
import so.cap.mobile.app.SessionModel
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapMenu
import so.cap.mobile.designsystem.CapMenuItem
import so.cap.mobile.designsystem.rememberCapHaptics
import so.cap.mobile.features.permissions.PermissionOutcome
import so.cap.mobile.features.permissions.RuntimeAppPermission
import so.cap.mobile.features.permissions.RuntimePermissionRequester
import so.cap.mobile.features.permissions.granted
import so.cap.mobile.features.studio.StudioBatchResult
import so.cap.mobile.features.studio.StudioDelivery
import so.cap.mobile.features.studio.StudioExportState
import so.cap.mobile.services.BubbleCamera
import so.cap.mobile.services.LiveRecording
import so.cap.mobile.services.LiveRecordings
import so.cap.mobile.services.RecordingKind
import so.cap.mobile.services.RecordingReadiness
import so.cap.mobile.services.ScreenRecordingService
import so.cap.mobile.services.ScreenRecordingState
import so.cap.mobile.services.StudioRecordingService
import so.cap.mobile.services.StudioRecordingState
import so.cap.mobile.services.overlay.LeaveRoomForOverlay

internal class OverlayControls(
    val screenCamera: Boolean,
    val overlayOff: Boolean,
    val onToggleScreenCamera: () -> Unit,
    val onTurnOnOverlay: () -> Unit,
)

internal class StudioControls(
    val state: StudioRecordingState,
    val camera: Boolean,
    val microphone: Boolean,
    val lastProject: String?,
    val export: StudioExportState?,
    val onToggleCamera: () -> Unit,
    val onToggleMicrophone: () -> Unit,
    val onRecord: () -> Unit,
    val onResume: (String) -> Unit,
)

internal class ScreenshotControls(
    val busy: Boolean,
    val last: LastScreenshot?,
    val wholePage: Boolean,
    val onWholePage: (Boolean) -> Unit,
    val onCapture: () -> Unit,
    val onImport: () -> Unit,
    val onResume: (String) -> Unit,
)

private val LIMIT_WARNING = 30.seconds

/** Turns what the app is doing into what the one screen shows. */
@Composable
internal fun RecorderControls(
    model: RecordModel,
    coordinator: RecordingCoordinator,
    session: SessionModel,
    folder: String?,
    onClearFolder: () -> Unit,
    captureMode: CaptureMode,
    onCaptureMode: (CaptureMode) -> Unit,
    motion: StageMotion,
    countdown: RecordingCountdown,
    delaySeconds: Int,
    onDelay: (Int) -> Unit,
    onCancelCountdown: () -> Unit,
    studio: StudioControls,
    screenshot: ScreenshotControls,
    overlay: OverlayControls,
    onMicrophone: (Boolean) -> Unit,
    capture: CapturePreferences,
    firstRun: FirstRunPreferences,
    permissions: RuntimePermissionRequester,
    askForCamera: () -> Unit,
    refreshPermissions: () -> Unit,
    startCameraRecording: () -> Unit,
    startScreenRecording: () -> Unit,
    onConfirmCameraDiscard: () -> Unit,
    onOpenSettings: () -> Unit,
    onOpenLibrary: () -> Unit,
    onOpenCap: (String) -> Unit,
    failedRecordings: List<RecentRecording>,
    onOpenFailedRecording: (jobId: String) -> Unit,
    onCloseResult: () -> Unit,
    current: Boolean,
    starting: Boolean,
    finder: @Composable (Modifier) -> Unit,
    preview: @Composable (Modifier) -> Unit,
) {
    val context = LocalContext.current
    val haptics = rememberCapHaptics()
    val phase = model.phase
    val screenState = model.screen
    val screenRecording = screenState as? ScreenRecordingState.Recording
    val studioRecording = studio.state as? StudioRecordingState.Recording
    val cameraRecording = phase as? RecordPhase.Recording
    val screenMicrophoneOn by ScreenRecordingService.microphoneOn.collectAsState()
    val studioMicrophoneOn by StudioRecordingService.microphoneOn.collectAsState()
    val endsAt =
        countdown.endsAtMillis
            ?: (screenState as? ScreenRecordingState.Counting)?.recordingAt
            ?: (studio.state as? StudioRecordingState.Counting)?.recordingAt
    val live = screenRecording != null || studioRecording != null || cameraRecording != null
    val paused =
        screenRecording?.paused ?: studioRecording?.paused ?: cameraRecording?.paused ?: false
    val saving =
        phase == RecordPhase.Finishing ||
            screenState == ScreenRecordingState.Saving ||
            studio.state == StudioRecordingState.Saving
    val after = coordinator.afterItem().takeIf { !live && endsAt == null && !saving }
    val visualPhase =
        when {
            endsAt != null && !live -> RecorderVisualPhase.Countdown
            live && paused -> RecorderVisualPhase.Paused
            live -> RecorderVisualPhase.Live
            saving -> RecorderVisualPhase.Saving
            after != null -> RecorderVisualPhase.After
            else -> RecorderVisualPhase.Idle
        }
    val idle = visualPhase == RecorderVisualPhase.Idle
    val instant = captureMode == CaptureMode.INSTANT
    val cameraMode = instant && model.mode == RecordMode.CAMERA
    val screenMode = instant && model.mode == RecordMode.SCREEN
    val shots = captureMode == CaptureMode.SCREENSHOT
    val delay = if (shots) maxOf(delaySeconds, SHORTEST_SCREENSHOT_DELAY) else delaySeconds
    val dial = remember { DialState(delay) }
    val heldAtZero by remember { derivedStateOf { dial.heldSeconds?.let { it == 0 } } }

    val limit =
        appliedLimit(
            cameraRecording != null || studioRecording != null,
            screenRecording,
            model.limit,
        )
    val elapsed: () -> Long = {
        when {
            screenRecording != null -> screenRecording.elapsed(System.currentTimeMillis())
            studioRecording != null -> studioRecording.elapsed(System.currentTimeMillis())
            cameraRecording != null -> cameraRecording.elapsedNow().inWholeMilliseconds
            else -> 0L
        }
    }
    var lastSeconds by remember { mutableStateOf(0L) }
    val result =
        if (after == null) null
        else
            rememberResult(
                after,
                coordinator,
                dial,
                onOpenCap = {
                    coordinator.dismissAfter()
                    onOpenCap(it)
                },
                onRecordAnother = coordinator::dismissAfter,
                onDiscard = coordinator::discardFailed,
            )
    BackHandler(enabled = after != null && current, onBack = onCloseResult)
    val clock =
        when {
            visualPhase == RecorderVisualPhase.Countdown -> DialClock.Counting(checkNotNull(endsAt))
            live ->
                DialClock.Running(
                    screenRecording ?: studioRecording ?: checkNotNull(cameraRecording),
                    paused,
                    elapsed,
                )
            saving -> DialClock.Filling(lastSeconds, 0f)
            result != null -> result.clock
            else -> DialClock.Resting(delay)
        }
    val ticking by rememberDialSeconds(clock)
    if (live) lastSeconds = ticking
    val nearLimit =
        live && limit != null && limit.inWholeSeconds - ticking <= LIMIT_WARNING.inWholeSeconds
    LaunchedEffect(ticking, visualPhase) {
        if (visualPhase == RecorderVisualPhase.Countdown && ticking > 0) haptics.detent()
    }
    LaunchedEffect(live) { if (live && ticking <= 1) haptics.start() }
    LaunchedEffect(nearLimit) { if (nearLimit) haptics.reject() }

    val microphoneOn =
        when {
            studioRecording != null -> studioMicrophoneOn
            screenRecording != null -> screenMicrophoneOn
            captureMode == CaptureMode.STUDIO -> studio.microphone
            else -> model.cameraMicrophoneOn
        }
    val voice = remember { RecorderVoice() }
    HearTheRoom(voice, listening = current && idle && !starting && !shots && microphoneOn == true)
    val recording by LiveRecordings.current.collectAsState()
    HearTheRecording(voice, recording.takeIf { live && !paused && current })

    val denied = cameraMode && idle && phase == RecordPhase.CameraDenied
    val broken = (phase as? RecordPhase.Unavailable)?.takeIf { cameraMode && idle }
    val notice =
        when {
            permissions.prime?.permission == RuntimeAppPermission.Camera -> null
            denied ->
                RecorderNotice(
                    stringResource(R.string.recorder_camera_denied_title),
                    stringResource(R.string.recorder_camera_denied_message),
                )
            broken != null ->
                RecorderNotice(stringResource(R.string.recorder_camera_unavailable), broken.message)
            else -> null
        }
    val form =
        when {
            result != null -> result.form
            !cameraMode || saving || denied || broken != null -> StageForm.Dial
            visualPhase == RecorderVisualPhase.Countdown -> StageForm.FinderCounting
            live -> StageForm.FinderLive
            else -> StageForm.Finder
        }

    val useScreen = {
        onCancelCountdown()
        capture.setInstantMode(RecordMode.SCREEN.name)
        model.choose(RecordMode.SCREEN)
    }
    val stop = {
        haptics.stop()
        when {
            screenRecording != null -> model.stopScreen()
            studioRecording != null -> studio.onRecord()
            else -> model.stop()
        }
    }
    val primary =
        when {
            result != null -> result.primary
            visualPhase == RecorderVisualPhase.Countdown ->
                RecorderAction(
                    stringResource(R.string.action_cancel),
                    ActionGlyph.Icon(CapIcons.Close),
                    ActionTone.Quiet,
                ) {
                    haptics.reject()
                    onCancelCountdown()
                }
            live ->
                RecorderAction(
                    stringResource(R.string.record_stop_short),
                    ActionGlyph.Stop,
                    ActionTone.Strong,
                    description = stringResource(R.string.recorder_stop),
                    state = recordingClock(ticking),
                    onClick = stop,
                )
            saving -> null
            notice != null && denied ->
                RecorderAction(
                    stringResource(R.string.permission_camera_allow),
                    ActionGlyph.Icon(CapIcons.Camera),
                    ActionTone.Go,
                    tag = "recorder-allow-camera",
                    onClick = askForCamera,
                )
            notice != null ->
                RecorderAction(
                    stringResource(R.string.after_try_again),
                    ActionGlyph.Icon(CapIcons.Replay),
                    ActionTone.Go,
                    tag = "recorder-retry-camera",
                    onClick = refreshPermissions,
                )
            shots ->
                RecorderAction(
                    stringResource(
                        if (screenshot.wholePage) R.string.long_screenshot_capture
                        else R.string.screenshot_capture
                    ),
                    ActionGlyph.Icon(
                        if (screenshot.wholePage) CapIcons.LongScreenshot else CapIcons.Screenshot
                    ),
                    ActionTone.Go,
                    enabled = !screenshot.busy,
                    description =
                        stringResource(
                            if (screenshot.wholePage) R.string.long_screenshot_capture
                            else R.string.recorder_take_screenshot
                        ),
                    onClick = screenshot.onCapture,
                )
            else ->
                RecorderAction(
                    stringResource(
                        if (cameraMode) R.string.record_from_camera else R.string.record_from_screen
                    ),
                    ActionGlyph.Record,
                    ActionTone.Go,
                    enabled = !cameraMode || phase == RecordPhase.Ready,
                    description = stringResource(R.string.recorder_start),
                ) {
                    haptics.tick()
                    when {
                        captureMode == CaptureMode.STUDIO -> studio.onRecord()
                        cameraMode -> startCameraRecording()
                        else -> startScreenRecording()
                    }
                }
        }
    val leading =
        if (!live) null
        else
            RecorderAction(
                stringResource(
                    if (paused) R.string.record_resume_short else R.string.record_pause_short
                ),
                ActionGlyph.Icon(if (paused) CapIcons.Play else CapIcons.Pause),
                if (paused) ActionTone.Go else ActionTone.Quiet,
                description =
                    stringResource(
                        if (paused) R.string.recorder_resume else R.string.recorder_pause
                    ),
                tag = "recorder-pause",
            ) {
                haptics.detent()
                when {
                    screenRecording != null -> ScreenRecordingService.togglePause(context)
                    studioRecording != null -> StudioRecordingService.togglePause(context)
                    else -> model.toggleRecordingPause()
                }
            }

    val microphone: () -> Unit = {
        when {
            screenRecording != null -> ScreenRecordingService.toggleMicrophone(context)
            studioRecording != null -> StudioRecordingService.toggleMicrophone(context)
            live -> model.toggleScreenMicrophone()
            captureMode == CaptureMode.STUDIO -> studio.onToggleMicrophone()
            model.hasMicrophone -> onMicrophone(!model.screenMicrophone)
            else ->
                permissions.ask(RuntimeAppPermission.Microphone) { outcome ->
                    model.updateMicrophonePermission(
                        RuntimeAppPermission.Microphone.granted(context)
                    )
                    if (outcome == PermissionOutcome.Granted) onMicrophone(true)
                }
        }
    }
    val choices =
        when {
            result != null -> result.choices
            saving -> RecorderChoices("saving", emptyList())
            shots ->
                screenshotChoices(
                    screenshot.wholePage,
                    screenshot.onWholePage,
                    screenshot.onImport,
                )
            !idle && !live -> RecorderChoices("starting", emptyList())
            else ->
                recordingChoices(
                    key =
                        "${captureMode.name}-${model.mode.name.takeIf { instant }}-" +
                            "${if (live) "live" else "open"}",
                    flip =
                        if (!cameraMode) null
                        else
                            CameraFlip(
                                back = model.facing == Facing.BACK,
                                enabled = !model.isFlipping && (phase == RecordPhase.Ready || live),
                                onFlip = model::flip,
                            ),
                    source =
                        if (instant && !live) {
                            { mode ->
                                onCancelCountdown()
                                capture.setInstantMode(mode.name)
                                model.choose(mode)
                            }
                        } else null,
                    live = live,
                    camera =
                        when {
                            live || cameraMode -> null
                            captureMode == CaptureMode.STUDIO -> studio.camera
                            else -> overlay.screenCamera
                        },
                    onCamera =
                        if (captureMode == CaptureMode.STUDIO) studio.onToggleCamera
                        else overlay.onToggleScreenCamera,
                    microphoneOn = microphoneOn,
                    soundsWhenMuted =
                        if (live) recording?.appSound == true
                        else model.hasMicrophone && !cameraMode,
                    onMicrophone = microphone,
                    onDiscard = if (live && cameraMode) onConfirmCameraDiscard else null,
                )
        }

    var grid by rememberSaveable { mutableStateOf(false) }
    var choosingFailure by rememberSaveable { mutableStateOf(false) }
    if (choosingFailure) {
        FailedRecordingsSheet(
            failedRecordings,
            coordinator.recordings,
            onDismiss = { choosingFailure = false },
            onOpen = {
                choosingFailure = false
                onOpenFailedRecording(it)
            },
        )
    }
    val minutes =
        rememberMinutesLeft(
            idle,
            when {
                captureMode == CaptureMode.STUDIO -> RecordingKind.STUDIO
                cameraMode -> RecordingKind.CAMERA
                else -> RecordingKind.INSTANT
            },
        )
    val hints = buildList {
        if (minutes != null && !shots) {
            add(
                RecorderHint(
                    "storage",
                    if (minutes == 0) stringResource(R.string.recorder_storage_full)
                    else pluralStringResource(R.plurals.recorder_storage_low, minutes, minutes),
                    CapIcons.Warning,
                    tag = "recorder-storage",
                    urgent = true,
                ) {
                    context.openStorageSettings()
                }
            )
        }
        if (folder != null && !starting) {
            add(
                RecorderHint(
                    "folder",
                    stringResource(
                        if (captureMode == CaptureMode.INSTANT) R.string.recorder_saves_to
                        else R.string.recorder_only_instant_saves_to,
                        folder,
                    ),
                    CapIcons.Folder,
                    tag = "recorder-folder",
                    trailing = CapIcons.Close,
                    onClickLabel = stringResource(R.string.recorder_leave_folder),
                    onClick = onClearFolder,
                )
            )
        }
        if (failedRecordings.isNotEmpty() && !starting) {
            add(
                RecorderHint(
                    "failed",
                    pluralStringResource(
                        R.plurals.failed_recordings,
                        failedRecordings.size,
                        failedRecordings.size,
                    ),
                    CapIcons.Replay,
                    tag = "failedRecordings",
                    onClickLabel = stringResource(R.string.review_failed_uploads),
                ) {
                    val only = failedRecordings.singleOrNull()
                    if (only != null) onOpenFailedRecording(only.jobId) else choosingFailure = true
                }
            )
        }
        studio.export?.let { export ->
            val id = export.request.project.id
            add(
                RecorderHint(
                    "export",
                    when (export) {
                        is StudioExportState.Running ->
                            stringResource(R.string.recorder_exporting, export.percent)
                        is StudioExportState.Finished ->
                            stringResource(
                                when {
                                    export.result is StudioBatchResult.Failed ->
                                        R.string.export_stopped
                                    export.delivery is StudioDelivery.Phone -> R.string.export_saved
                                    else -> R.string.export_ready
                                }
                            )
                    },
                    CapIcons.Studio,
                    tag = "studio-export-status",
                ) {
                    studio.onResume(id)
                }
            )
        }
        if (captureMode == CaptureMode.STUDIO && folder == null) {
            studio.lastProject?.let { id ->
                if (id == studio.export?.request?.project?.id) return@let
                add(
                    RecorderHint(
                        "resume",
                        stringResource(R.string.studio_panel_resume),
                        CapIcons.Studio,
                        tag = "studio-resume",
                    ) {
                        studio.onResume(id)
                    }
                )
            }
        }
        if (shots && folder == null) {
            screenshot.last?.let { last ->
                add(
                    RecorderHint(
                        "resume-screenshot",
                        stringResource(R.string.screenshot_resume),
                        CapIcons.Pen,
                        tag = "screenshot-resume",
                        picture = last.picture,
                    ) {
                        screenshot.onResume(last.id)
                    }
                )
            }
        }
        if (notice != null) {
            add(
                RecorderHint(
                    "use-screen",
                    stringResource(R.string.recorder_use_screen),
                    CapIcons.Phone,
                    onClick = useScreen,
                )
            )
        } else if (screenMode && overlay.overlayOff && folder == null) {
            add(
                RecorderHint(
                    "overlay",
                    stringResource(R.string.overlay_off),
                    CapIcons.PictureInPicture,
                    onClick = overlay.onTurnOnOverlay,
                )
            )
        }
    }

    val modes =
        CaptureMode.entries.map { option ->
            RecorderDialMode(
                option.name,
                stringResource(option.title),
                stringResource(option.shortTitle),
                enabled = idle,
            )
        }
    var corner by remember { mutableStateOf<BubbleCorner?>(null) }
    var cornerPicked by remember { mutableStateOf(false) }
    LaunchedEffect(capture, idle, current) {
        if (idle && current) {
            cornerPicked = false
            corner = BubbleCorner.of(capture.bubble())
        }
    }
    val bubbleFacing by BubbleCamera.facing.collectAsState()
    val withCamera =
        idle &&
            ((screenMode && overlay.screenCamera) ||
                (captureMode == CaptureMode.STUDIO && studio.camera))
    if (withCamera) {
        SeatFloatingCamera(
            corner,
            cornerPicked,
            capture,
            motion.space?.seat?.translate(motion.origin),
        )
    }
    LeaveRoomForOverlay(
        motion.space?.clear?.translate(motion.origin)?.takeIf {
            current && (live || endsAt != null) && !cameraMode
        }
    )
    val latest = rememberLatestCap(session)
    val account = session.bootstrap?.user?.displayName.orEmpty()
    RecorderHome(
        modes = modes,
        mode = captureMode.name,
        onMode = { id ->
            onCancelCountdown()
            onCaptureMode(CaptureMode.valueOf(id))
        },
        phase = visualPhase,
        form = form,
        clock = clock,
        words =
            dialWords(
                visualPhase,
                captureMode,
                straightAway = heldAtZero ?: (delay == 0),
                nearLimit,
                videoOnly = live && cameraMode && microphoneOn == null,
                trouble = recordingTrouble(recording.takeIf { live }),
                preparing = cameraMode && phase == RecordPhase.Preparing,
                wholePage = screenshot.wholePage,
                first = rememberFirstRecording(firstRun, visualPhase, clock),
            ),
        primary = primary,
        choices = choices,
        header =
            RecorderHeader(
                latest,
                account,
                onOpenLibrary,
                onOpenSettings,
                onCloseResult,
            ),
        delay =
            if (!idle || notice != null) null
            else
                DelayControl(
                    delay,
                    if (shots) SHORTEST_SCREENSHOT_DELAY else 0,
                    name = stringResource(R.string.recorder_delay),
                    value =
                        if (delay == 0) stringResource(R.string.recorder_delay_none)
                        else pluralStringResource(R.plurals.recorder_delay_seconds, delay, delay),
                    clear = stringResource(R.string.recorder_delay_clear),
                    onDelay = onDelay,
                ),
        leading = leading,
        hints = hints,
        voice = voice,
        camera =
            if (!withCamera) null
            else
                CameraSeat(
                    corner ?: BubbleCorner.BottomEnd,
                    onCorner = {
                        corner = it
                        cornerPicked = true
                    },
                    onFlip = BubbleCamera::flip,
                    flipped = bubbleFacing == Facing.BACK,
                    preview = preview,
                ),
        finder = if (cameraMode && notice == null && result == null && !saving) finder else null,
        finderTools = {
            FinderTools(
                FinderControls(
                    shown = phase == RecordPhase.Ready && endsAt == null || live,
                    grid = grid,
                    onGrid = { grid = it },
                    zoom = model.zoom,
                    zooms = model.zoomRange,
                    onZoom = model::zoomTo,
                    onFocus = model::focusOn,
                )
            )
        },
        picture = result?.picture,
        pictureAspect = result?.aspect,
        info = result?.info,
        notice = notice,
        dial = dial,
        motion = motion,
    )
}

@Composable
internal fun dialWords(
    phase: RecorderVisualPhase,
    mode: CaptureMode,
    straightAway: Boolean,
    nearLimit: Boolean,
    videoOnly: Boolean,
    preparing: Boolean,
    trouble: String? = null,
    wholePage: Boolean = false,
    first: FirstRecording? = null,
): DialWords {
    val resources = LocalResources.current
    val shots = mode == CaptureMode.SCREENSHOT
    val label =
        when {
            phase == RecorderVisualPhase.Countdown -> stringResource(R.string.recorder_starts_in)
            phase != RecorderVisualPhase.Idle -> null
            shots && !wholePage -> stringResource(R.string.recorder_captures_in)
            straightAway -> stringResource(R.string.recorder_starts_now)
            else -> stringResource(R.string.recorder_starts_in)
        }
    val caption =
        when (phase) {
            RecorderVisualPhase.Countdown ->
                stringResource(
                    if (shots) R.string.recorder_countdown_shot
                    else R.string.recorder_countdown_hint
                )
            RecorderVisualPhase.Live ->
                when {
                    nearLimit -> stringResource(R.string.recorder_free_limit_caption)
                    trouble != null -> trouble
                    videoOnly -> stringResource(R.string.recorder_camera_video_only)
                    else -> stringResource(first?.caption ?: R.string.recorder_recording)
                }
            RecorderVisualPhase.Paused ->
                stringResource(
                    if (videoOnly) R.string.recorder_camera_video_only else R.string.record_paused
                )
            RecorderVisualPhase.Saving -> stringResource(R.string.record_saving)
            RecorderVisualPhase.After -> ""
            RecorderVisualPhase.Idle ->
                when {
                    preparing -> stringResource(R.string.record_starting_camera)
                    shots && wholePage -> stringResource(R.string.long_screenshot_caption)
                    shots ->
                        resources.displayMetrics.let {
                            stringResource(
                                R.string.record_dimensions,
                                it.widthPixels,
                                it.heightPixels,
                            )
                        }
                    mode == CaptureMode.STUDIO -> stringResource(R.string.recorder_studio_caption)
                    else -> stringResource(first?.caption ?: R.string.recorder_instant_caption)
                }
        }
    return DialWords(label, caption, strong = nearLimit || videoOnly || trouble != null)
}

/** Turning the viewfinder's camera round. Its presence means the camera is the source. */
internal class CameraFlip(val back: Boolean, val enabled: Boolean, val onFlip: () -> Unit)

@Composable
internal fun recordingChoices(
    key: String,
    flip: CameraFlip?,
    source: ((RecordMode) -> Unit)?,
    live: Boolean,
    camera: Boolean?,
    onCamera: () -> Unit,
    microphoneOn: Boolean?,
    soundsWhenMuted: Boolean,
    onMicrophone: () -> Unit,
    onDiscard: (() -> Unit)?,
): RecorderChoices {
    var choosing by remember { mutableStateOf(false) }
    val cameraMode = flip != null
    val items = buildList {
        if (source != null) {
            add(
                RecorderChoice(
                    "source",
                    stringResource(
                        if (cameraMode) R.string.recorder_mode_camera
                        else R.string.recorder_mode_screen
                    ),
                    if (cameraMode) CapIcons.PhotoCamera else CapIcons.Phone,
                    opens = true,
                    description = stringResource(R.string.record_source),
                    state =
                        stringResource(
                            if (cameraMode) R.string.recorder_mode_camera
                            else R.string.recorder_mode_screen
                        ),
                    tag = "recording-source",
                    menu = {
                        CapMenu(choosing, onDismiss = { choosing = false }) {
                            ModePicker(
                                if (cameraMode) RecordMode.CAMERA else RecordMode.SCREEN,
                                onChoose = {
                                    choosing = false
                                    source(it)
                                },
                            )
                        }
                    },
                ) {
                    choosing = true
                }
            )
        }
        if (onDiscard != null) {
            add(
                RecorderChoice(
                    "discard",
                    stringResource(R.string.recorder_discard),
                    CapIcons.Delete,
                    description = stringResource(R.string.discard_failed_recording),
                    onClick = onDiscard,
                )
            )
        }
        if (flip != null) {
            val back = flip.back
            add(
                RecorderChoice(
                    "flip",
                    stringResource(if (back) R.string.recorder_back else R.string.recorder_front),
                    CapIcons.FlipCamera,
                    enabled = flip.enabled,
                    description =
                        stringResource(
                            if (back) R.string.recorder_flip_to_front
                            else R.string.recorder_flip_to_back
                        ),
                    tag = "recorder-camera-flip",
                    onClick = flip.onFlip,
                )
            )
        }
        if (camera != null) {
            add(
                RecorderChoice(
                    "camera",
                    stringResource(
                        if (camera) R.string.record_camera_label else R.string.recorder_camera_off
                    ),
                    if (camera) CapIcons.Camera else CapIcons.CameraOff,
                    on = camera,
                    description =
                        stringResource(
                            if (camera) R.string.recorder_camera_preview_off
                            else R.string.recorder_camera_preview_on
                        ),
                    onClick = onCamera,
                )
            )
        }
        add(
            RecorderChoice(
                "microphone",
                stringResource(
                    when {
                        microphoneOn == true -> R.string.recorder_microphone
                        soundsWhenMuted -> R.string.recorder_app_sound
                        microphoneOn == null -> R.string.recorder_no_sound
                        else -> R.string.recorder_mic_off
                    }
                ),
                if (microphoneOn == true) CapIcons.Mic else CapIcons.MicOff,
                on = microphoneOn == true,
                enabled = microphoneOn != null,
                description =
                    stringResource(
                        if (live && microphoneOn == true) R.string.recorder_mute_microphone
                        else R.string.recorder_microphone
                    ),
                state =
                    if (live && cameraMode && microphoneOn == null)
                        stringResource(R.string.recorder_camera_no_sound)
                    else null,
                onClick = onMicrophone,
            )
        )
    }
    return RecorderChoices(key, items)
}

/**
 * Listens only while this screen is in front, idle, and allowed to; the recording owns it after.
 */
@Composable
private fun HearTheRoom(voice: RecorderVoice, listening: Boolean) {
    val owner = LocalLifecycleOwner.current
    LaunchedEffect(owner, voice, listening) {
        if (!listening) return@LaunchedEffect
        owner.repeatOnLifecycle(Lifecycle.State.RESUMED) {
            withContext(Dispatchers.IO) {
                val level = SoundLevel(AudioSource.SAMPLE_RATE, report = voice::heard)
                val microphone = MicrophoneCapture { pcm, _ -> level.add(pcm) }
                try {
                    microphone.start()
                    awaitCancellation()
                } finally {
                    microphone.stop()
                    voice.silence()
                }
            }
        }
    }
}

/** What someone recording would want to know now, while they can still do something about it. */
@Composable
private fun recordingTrouble(recording: LiveRecording?): String? {
    val minutes by
        remember(recording) {
            derivedStateOf {
                recording
                    ?.space
                    ?.takeIf { it.low }
                    ?.let { (it.seconds / 60).toInt().coerceAtLeast(1) }
            }
        }
    val offline by
        remember(recording) { derivedStateOf { recording?.transfer?.waitingForNetwork == true } }
    val left = minutes
    return when {
        left != null -> pluralStringResource(R.plurals.recorder_space_left, left, left)
        offline -> stringResource(R.string.recorder_recording_offline)
        else -> null
    }
}

/** The recording already measures its own microphone, so there is nothing to open twice. */
@Composable
private fun HearTheRecording(voice: RecorderVoice, recording: LiveRecording?) {
    LaunchedEffect(voice, recording) {
        if (recording == null) return@LaunchedEffect
        try {
            var next = 0L
            while (true) {
                withInfiniteAnimationFrameMillis { now ->
                    if (now >= next) {
                        next = now + LEVEL_MILLIS
                        voice.heard(recording.level)
                    }
                }
            }
        } finally {
            voice.silence()
        }
    }
}

private const val LEVEL_MILLIS = 33L
private const val FEW_MINUTES = 10

@Composable
private fun rememberMinutesLeft(idle: Boolean, kind: RecordingKind): Int? {
    val context = LocalContext.current
    val minutes by
        produceState<Int?>(null, idle, kind) {
            if (!idle) return@produceState
            value =
                withContext(Dispatchers.IO) {
                    (RecordingReadiness.spaceLeft(context, kind).seconds / 60).toInt().takeIf {
                        it < FEW_MINUTES
                    }
                }
        }
    return minutes
}

private fun Context.openStorageSettings() {
    try {
        startActivity(
            android.content.Intent(android.provider.Settings.ACTION_INTERNAL_STORAGE_SETTINGS)
        )
    } catch (_: android.content.ActivityNotFoundException) {}
}

@Composable
internal fun ModePicker(
    mode: RecordMode,
    onChoose: (RecordMode) -> Unit,
    modifier: Modifier = Modifier,
) {
    Column(modifier) {
        for ((option, title, icon) in
            listOf(
                Triple(RecordMode.CAMERA, R.string.recorder_mode_camera, CapIcons.PhotoCamera),
                Triple(RecordMode.SCREEN, R.string.recorder_mode_screen, CapIcons.Phone),
            )) {
            CapMenuItem(
                stringResource(title),
                onClick = { onChoose(option) },
                modifier = Modifier.testTag("source-${option.name}"),
                icon = icon,
                selected = option == mode,
            )
        }
    }
}
