package so.cap.mobile.features.record

import androidx.annotation.DrawableRes
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.spring
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectHorizontalDragGestures
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.Layout
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import kotlin.math.abs
import so.cap.kit.CapSummary
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapIconButton
import so.cap.mobile.designsystem.CapPrimaryButton
import so.cap.mobile.designsystem.CapSwitchTrack
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapTopBar
import so.cap.mobile.designsystem.CapType

enum class RecorderVisualPhase {
    Idle,
    Countdown,
    Live,
    Paused,
    Saved,
}

data class RecorderDialMode(
    val id: String,
    val title: String,
    val label: String,
    val enabled: Boolean = true,
)

data class RecorderNoticeAction(val label: String, val onClick: () -> Unit)

data class RecorderNotice(
    val title: String,
    val message: String,
    val primary: RecorderNoticeAction? = null,
    val secondary: RecorderNoticeAction? = null,
)

@Composable
fun RecorderHome(
    modes: List<RecorderDialMode>,
    mode: String,
    onMode: (String) -> Unit,
    phase: RecorderVisualPhase,
    readout: String,
    caption: String,
    clock: String,
    microphoneOn: Boolean?,
    cameraOn: Boolean,
    cameraVisible: Boolean,
    cameraInteractive: Boolean,
    readoutWarning: Boolean,
    accessoryVisible: Boolean,
    shutterEnabled: Boolean,
    screenshot: Boolean,
    saved: Boolean,
    latestCap: CapSummary?,
    onShutter: () -> Unit,
    onPause: () -> Unit,
    onMicrophone: () -> Unit,
    onCamera: () -> Unit,
    onLibrary: () -> Unit,
    onSettings: () -> Unit,
    accountName: String,
    modifier: Modifier = Modifier,
    cameraRecording: Boolean = false,
    notice: RecorderNotice? = null,
    preparing: Boolean = false,
    cameraPreview: (@Composable (Modifier) -> Unit)? = null,
    dialAccessory: (@Composable () -> Unit)? = null,
    dialSeconds: Long = 0L,
    onConfirmCameraDiscard: (() -> Unit)? = null,
    source: (@Composable () -> Unit)? = null,
    shutterTitle: String? = null,
    uploadRecovery: (@Composable () -> Unit)? = null,
    accessory: (@Composable () -> Unit)? = null,
) {
    val open = phase == RecorderVisualPhase.Idle || phase == RecorderVisualPhase.Saved
    val colors = CapTheme.colors
    val active = phase == RecorderVisualPhase.Live || phase == RecorderVisualPhase.Paused
    val stagePreview =
        if (cameraVisible && cameraOn && !cameraInteractive && notice == null) cameraPreview
        else null
    val cameraStage = stagePreview != null
    val haptics = LocalHapticFeedback.current
    val select: (RecorderDialMode) -> Unit = { option ->
        if (option.enabled && option.id != mode) {
            haptics.performHapticFeedback(HapticFeedbackType.SegmentTick)
            onMode(option.id)
        }
    }
    Box(
        modifier
            .fillMaxSize()
            .background(colors.canvas)
            .windowInsetsPadding(WindowInsets.safeDrawing.only(WindowInsetsSides.Vertical)),
        contentAlignment = Alignment.TopCenter,
    ) {
        Column(Modifier.widthIn(max = 560.dp).fillMaxSize()) {
            BoxWithConstraints(Modifier.weight(1f).fillMaxWidth()) {
                val scroll = rememberScrollState()
                val pairedActions = maxWidth >= 400.dp && LocalDensity.current.fontScale <= 1.15f
                LaunchedEffect(mode, open) { scroll.scrollTo(0) }
                Layout(
                    modifier =
                        Modifier.fillMaxWidth()
                            .verticalScroll(scroll)
                            .heightIn(min = maxHeight)
                            .pointerInput(modes, mode, open) {
                                if (!open) return@pointerInput
                                var drag = 0f
                                detectHorizontalDragGestures(
                                    onDragStart = { drag = 0f },
                                    onDragEnd = {
                                        if (abs(drag) >= 36.dp.toPx()) {
                                            val next =
                                                modes.indexOfFirst { it.id == mode } +
                                                    if (drag < 0) 1 else -1
                                            modes.getOrNull(next)?.let(select)
                                        }
                                    },
                                    onHorizontalDrag = { _, amount -> drag += amount },
                                )
                            },
                    content = {
                        Column {
                            if (open) {
                                RecorderHeader(latestCap, saved, onLibrary, accountName, onSettings)
                                ModeTabs(modes, mode, select)
                            } else if (active && cameraStage) {
                                Row(
                                    Modifier.fillMaxWidth().padding(12.dp),
                                    horizontalArrangement =
                                        Arrangement.spacedBy(8.dp, Alignment.CenterHorizontally),
                                    verticalAlignment = Alignment.CenterVertically,
                                ) {
                                    Box(
                                        Modifier.size(10.dp)
                                            .clip(CircleShape)
                                            .background(
                                                if (phase == RecorderVisualPhase.Live)
                                                    colors.playhead
                                                else colors.onCanvasSecondary
                                            )
                                    )
                                    Text(
                                        readout,
                                        style = CapType.mediaTime,
                                        color = colors.onCanvas,
                                    )
                                    Text(
                                        caption,
                                        style = CapType.secondary,
                                        color = colors.onCanvasSecondary,
                                    )
                                }
                            }
                        }
                        when {
                            notice != null -> RecorderNoticeContent(notice)
                            stagePreview != null ->
                                CameraStage(stagePreview, preparing, phase, readout, caption)
                            phase == RecorderVisualPhase.Countdown ->
                                CountdownFace(readout, caption)
                            preparing ->
                                Box(Modifier.fillMaxWidth(), contentAlignment = Alignment.Center) {
                                    CircularProgressIndicator(color = colors.link)
                                }
                            else -> MinuteDial(readout, dialSeconds, caption, readoutWarning)
                        }
                        Column(
                            Modifier.padding(horizontal = CapTheme.pageMargin)
                                .heightIn(min = if (screenshot && open) 200.dp else 0.dp)
                                .padding(bottom = 18.dp)
                        ) {
                            if (open && accessoryVisible) {
                                source?.invoke()
                                if (
                                    dialAccessory != null &&
                                        uploadRecovery != null &&
                                        !screenshot &&
                                        pairedActions
                                ) {
                                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                                        Column(Modifier.weight(1f)) { dialAccessory() }
                                        Column(Modifier.weight(1f)) { uploadRecovery() }
                                    }
                                } else {
                                    dialAccessory?.invoke()
                                    uploadRecovery?.invoke()
                                }
                            }
                            if (cameraStage && accessoryVisible) {
                                Row(
                                    Modifier.fillMaxWidth(),
                                    verticalAlignment = Alignment.CenterVertically,
                                    horizontalArrangement = Arrangement.End,
                                ) {
                                    if (active && onConfirmCameraDiscard != null) {
                                        TextButton(
                                            onClick = onConfirmCameraDiscard,
                                            modifier = Modifier.weight(1f),
                                        ) {
                                            Text(
                                                stringResource(R.string.discard_failed_recording),
                                                style = CapType.control,
                                            )
                                        }
                                    }
                                    accessory?.invoke()
                                }
                            } else if (
                                !cameraStage &&
                                    cameraVisible &&
                                    notice == null &&
                                    (cameraInteractive || cameraOn)
                            ) {
                                CameraInput(cameraOn, cameraInteractive, onCamera, cameraPreview) {
                                    if (accessoryVisible) accessory?.invoke()
                                }
                            }
                            if (!screenshot && (open || active)) {
                                val microphoneLabel = stringResource(R.string.recorder_microphone)
                                val videoOnly = active && cameraRecording && microphoneOn == null
                                InputSwitch(
                                    label =
                                        if (videoOnly)
                                            stringResource(R.string.recorder_camera_video_only)
                                        else microphoneLabel,
                                    description =
                                        if (active && microphoneOn == true)
                                            stringResource(R.string.recorder_mute_microphone)
                                        else microphoneLabel,
                                    unavailableState =
                                        if (videoOnly)
                                            stringResource(R.string.recorder_camera_no_sound)
                                        else null,
                                    checked = microphoneOn == true,
                                    enabled = microphoneOn != null,
                                    onToggle = onMicrophone,
                                ) {
                                    RecorderIcon(
                                        if (microphoneOn == true) R.drawable.ic_cap_mic
                                        else R.drawable.ic_cap_mic_off
                                    )
                                }
                            }
                        }
                    },
                ) { children, constraints ->
                    val natural = constraints.copy(minHeight = 0)
                    val header = children[0].measure(natural)
                    val inputs = children[2].measure(natural)
                    val available = constraints.minHeight - header.height - inputs.height
                    val maxDial = if (cameraStage || !open) 640.dp else 382.dp
                    val dialHeight = available.coerceIn(136.dp.roundToPx(), maxDial.roundToPx())
                    val dial = children[1].measure(natural.copy(minHeight = dialHeight))
                    val gap = (available - dial.height).coerceAtLeast(0)
                    val height = header.height + gap + dial.height + inputs.height
                    layout(constraints.maxWidth, height) {
                        header.placeRelative(0, 0)
                        dial.placeRelative(0, header.height + if (open) gap else gap / 2)
                        inputs.placeRelative(0, height - inputs.height)
                    }
                }
            }
            if (notice?.primary != null) {
                NoticeActions(notice.primary, notice.secondary)
            } else {
                RecorderActions(
                    phase,
                    clock,
                    shutterTitle,
                    screenshot,
                    shutterEnabled,
                    onShutter,
                    onPause,
                )
            }
        }
    }
}

@Composable
private fun RecorderHeader(
    latest: CapSummary?,
    saved: Boolean,
    onLibrary: () -> Unit,
    accountName: String,
    onSettings: () -> Unit,
) {
    val colors = CapTheme.colors
    val compact = LocalDensity.current.fontScale > 1.35f
    CapTopBar(
        modifier = Modifier.padding(top = 4.dp, bottom = 18.dp, end = 4.dp),
        navigation = {
            if (compact) {
                RecorderLibraryTile(latest, saved, enabled = true, onClick = onLibrary)
            } else {
                Image(
                    painterResource(CapTheme.lockup),
                    "Cap",
                    Modifier.padding(start = 12.dp, end = 10.dp).size(106.dp, 40.dp),
                )
            }
        },
        actions = {
            if (!compact) RecorderLibraryTile(latest, saved, enabled = true, onClick = onLibrary)
            CapIconButton(
                icon = R.drawable.ic_recorder_settings,
                label = stringResource(R.string.recorder_open_settings),
                onClick = onSettings,
                tint = colors.onCanvas,
                modifier =
                    Modifier.clip(CircleShape).semantics {
                        if (accountName.isNotBlank()) stateDescription = accountName
                    },
            )
        },
    )
}

@Composable
private fun ModeTabs(
    modes: List<RecorderDialMode>,
    mode: String,
    onSelect: (RecorderDialMode) -> Unit,
) {
    val colors = CapTheme.colors
    val style = CapType.control
    val measurer = rememberTextMeasurer()
    BoxWithConstraints(Modifier.fillMaxWidth().padding(horizontal = CapTheme.compactMargin)) {
        val tabWidth = (maxWidth - 8.dp) / modes.size
        val stacked =
            with(LocalDensity.current) {
                modes.any { measurer.measure(it.label, style).size.width.toDp() + 8.dp > tabWidth }
            }
        val container =
            Modifier.fillMaxWidth()
                .clip(RoundedCornerShape(16.dp))
                .background(colors.panel)
                .border(CapTheme.hairline, colors.hairline, RoundedCornerShape(16.dp))
                .padding(4.dp)
                .selectableGroup()
        if (stacked) {
            var expanded by remember { mutableStateOf(false) }
            val current = modes.first { it.id == mode }
            Box {
                Row(
                    container
                        .clickable(role = Role.Button) { expanded = true }
                        .heightIn(min = CapTheme.touchTarget)
                        .padding(horizontal = 12.dp)
                        .semantics { contentDescription = current.title },
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Text(
                        current.label,
                        style = CapType.control,
                        color = colors.onCanvas,
                        modifier = Modifier.weight(1f),
                    )
                    RecorderIcon(R.drawable.ic_cap_chevron_down)
                }
                DropdownMenu(
                    expanded = expanded,
                    onDismissRequest = { expanded = false },
                    containerColor = colors.canvas,
                ) {
                    modes.forEach { option ->
                        ModeTab(
                            option,
                            option.id == mode,
                            {
                                expanded = false
                                onSelect(it)
                            },
                            Modifier.fillMaxWidth().padding(horizontal = 12.dp),
                        )
                    }
                }
            }
        } else {
            Row(container) {
                modes.forEach { ModeTab(it, it.id == mode, onSelect, Modifier.weight(1f)) }
            }
        }
    }
}

@Composable
private fun ModeTab(
    item: RecorderDialMode,
    selected: Boolean,
    onSelect: (RecorderDialMode) -> Unit,
    modifier: Modifier,
) {
    val colors = CapTheme.colors
    val shape = RoundedCornerShape(12.dp)
    val background = if (CapTheme.isDark) colors.selectedTray else colors.canvas
    Box(
        modifier
            .heightIn(min = CapTheme.touchTarget)
            .testTag("recorder-dial-label-${item.id}")
            .then(
                if (selected) Modifier.shadow(3.dp, shape).background(background, shape)
                else Modifier
            )
            .clip(shape)
            .selectable(selected, enabled = item.enabled, role = Role.Tab) { onSelect(item) }
            .semantics {
                contentDescription = item.title
                if (!item.enabled) stateDescription = "Coming soon"
            },
        contentAlignment = Alignment.Center,
    ) {
        Text(
            item.label,
            style = CapType.control,
            color = if (selected) colors.link else colors.onCanvasSecondary,
        )
    }
}

@Composable
private fun CameraStage(
    preview: @Composable (Modifier) -> Unit,
    starting: Boolean,
    phase: RecorderVisualPhase,
    readout: String,
    caption: String,
) {
    val colors = CapTheme.colors
    val camera = stringResource(R.string.record_camera_preview)
    BoxWithConstraints(Modifier.fillMaxWidth(), contentAlignment = Alignment.Center) {
        val counting = phase == RecorderVisualPhase.Countdown
        val showCaption = phase == RecorderVisualPhase.Idle || phase == RecorderVisualPhase.Saved
        val height = (minHeight - if (showCaption) 52.dp else 20.dp).coerceAtLeast(120.dp)
        val width = minOf(maxWidth - 48.dp, height * .75f).coerceAtLeast(1.dp)
        Column(
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            Box(
                Modifier.width(width)
                    .height(height)
                    .clip(RoundedCornerShape(16.dp))
                    .background(colors.panel)
                    .then(
                        if (counting) Modifier.alpha(0f)
                        else
                            Modifier.testTag("recorder-camera").semantics {
                                contentDescription = camera
                            }
                    ),
                contentAlignment = Alignment.Center,
            ) {
                preview(Modifier.fillMaxSize())
            }
            if (showCaption) {
                Text(
                    caption,
                    style = CapType.bodyText,
                    color = colors.onCanvasSecondary,
                    textAlign = TextAlign.Center,
                )
            }
        }
        if (starting) {
            Column(
                horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                CircularProgressIndicator(color = colors.link)
                Text(
                    stringResource(R.string.record_starting_camera),
                    color = colors.onCanvas,
                    style = CapType.control,
                )
            }
        }
        if (counting) CountdownFace(readout, caption)
    }
}

@Composable
private fun CountdownFace(readout: String, caption: String) {
    val colors = CapTheme.colors
    Column(
        Modifier.fillMaxWidth()
            .padding(horizontal = CapTheme.pageMargin)
            .testTag("recorder-timer-caption"),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(16.dp, Alignment.CenterVertically),
    ) {
        Text(
            stringResource(R.string.record_starts_in),
            style = CapType.panelHeading,
            color = colors.onCanvas,
            textAlign = TextAlign.Center,
        )
        Text(readout, style = CapType.idleClock, color = colors.onCanvas)
        Text(
            caption,
            style = CapType.bodyText,
            color = colors.onCanvasSecondary,
            textAlign = TextAlign.Center,
        )
    }
}

@Composable
private fun RecorderNoticeContent(notice: RecorderNotice) {
    val colors = CapTheme.colors
    Column(
        Modifier.fillMaxWidth().padding(CapTheme.pageMargin).testTag("recorder-permission"),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(12.dp, Alignment.CenterVertically),
    ) {
        Text(
            notice.title,
            style = CapType.panelHeading,
            color = colors.onCanvas,
            textAlign = TextAlign.Center,
            modifier = Modifier.semantics { heading() },
        )
        Text(
            notice.message,
            style = CapType.bodyText,
            color = colors.onCanvasSecondary,
            textAlign = TextAlign.Center,
        )
    }
}

@Composable
private fun NoticeActions(primary: RecorderNoticeAction, secondary: RecorderNoticeAction?) {
    Column(
        Modifier.fillMaxWidth()
            .verticalScroll(rememberScrollState())
            .padding(horizontal = CapTheme.compactMargin, vertical = 12.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        CapPrimaryButton(
            text = primary.label,
            onClick = primary.onClick,
            modifier = Modifier.fillMaxWidth(),
        )
        secondary?.let {
            TextButton(
                onClick = it.onClick,
                modifier = Modifier.fillMaxWidth().heightIn(min = CapTheme.touchTarget),
            ) {
                Text(it.label, style = CapType.control, color = CapTheme.colors.link)
            }
        }
    }
}

@Composable
fun RecorderCameraFlipButton(
    visible: Boolean,
    facingBack: Boolean,
    enabled: Boolean,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
) {
    if (!visible) return
    val turn by
        animateFloatAsState(
            targetValue = if (facingBack) 180f else 0f,
            animationSpec = spring(stiffness = 300f),
            label = "recorder-camera-flip-turn",
        )
    val label =
        stringResource(
            if (facingBack) R.string.recorder_flip_to_front else R.string.recorder_flip_to_back
        )
    Box(
        modifier
            .size(48.dp)
            .testTag("recorder-camera-flip")
            .clip(CircleShape)
            .background(CapTheme.colors.quietFill)
            .clickable(enabled = enabled, role = Role.Button, onClick = onClick)
            .semantics { contentDescription = label }
            .alpha(if (enabled) 1f else 0.5f),
        contentAlignment = Alignment.Center,
    ) {
        Icon(
            painterResource(R.drawable.ic_cameraswitch),
            contentDescription = null,
            modifier = Modifier.size(20.dp).graphicsLayer { rotationY = turn },
            tint = CapTheme.colors.onCanvas,
        )
    }
}

@Composable
internal fun RecorderIcon(@DrawableRes resource: Int, color: Color = CapTheme.colors.onCanvas) {
    Icon(painterResource(resource), null, Modifier.size(22.dp), tint = color)
}

@Composable
internal fun RecorderRow(
    label: String,
    modifier: Modifier = Modifier,
    color: Color = CapTheme.colors.onCanvas,
    leading: @Composable () -> Unit,
    trailing: @Composable () -> Unit,
) {
    Row(
        modifier.fillMaxWidth().heightIn(min = 60.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Box(Modifier.defaultMinSize(minWidth = 26.dp), contentAlignment = Alignment.Center) {
            leading()
        }
        Text(label, style = CapType.control, color = color, modifier = Modifier.weight(1f))
        trailing()
    }
}

@Composable
private fun InputSwitch(
    label: String,
    description: String,
    checked: Boolean,
    onToggle: () -> Unit,
    enabled: Boolean = true,
    unavailableState: String? = null,
    leading: @Composable () -> Unit,
) {
    val dim = if (enabled) Modifier else Modifier.alpha(0.5f)
    RecorderRow(
        label,
        modifier =
            Modifier.clip(RoundedCornerShape(12.dp))
                .then(if (unavailableState == null) dim else Modifier)
                .toggleable(
                    checked,
                    enabled = enabled,
                    role = Role.Switch,
                    onValueChange = { onToggle() },
                )
                .semantics {
                    contentDescription = description
                    if (unavailableState != null) stateDescription = unavailableState
                },
        leading = leading,
    ) {
        CapSwitchTrack(checked, if (unavailableState != null) dim else Modifier)
    }
}

@Composable
private fun CameraInput(
    on: Boolean,
    interactive: Boolean,
    onToggle: () -> Unit,
    preview: (@Composable (Modifier) -> Unit)?,
    flip: @Composable () -> Unit,
) {
    val label = stringResource(R.string.record_camera_label)
    val description =
        stringResource(
            when {
                !interactive -> R.string.record_camera_preview
                on -> R.string.recorder_camera_preview_off
                else -> R.string.recorder_camera_preview_on
            }
        )
    val leading: @Composable () -> Unit = {
        if (on) {
            Box(
                Modifier.size(68.dp)
                    .clip(CircleShape)
                    .testTag("recorder-camera")
                    .background(CapTheme.colors.quietFill)
                    .then(
                        if (interactive) Modifier
                        else Modifier.semantics { contentDescription = description }
                    ),
                contentAlignment = Alignment.Center,
            ) {
                RecorderIcon(R.drawable.ic_cap_camera, CapTheme.colors.onCanvasSecondary)
                preview?.invoke(Modifier.fillMaxSize())
            }
        } else {
            RecorderIcon(R.drawable.ic_cap_camera_off)
        }
    }
    if (interactive) {
        InputSwitch(label, description, on, onToggle, leading = leading)
    } else {
        RecorderRow(
            stringResource(R.string.record_preview_label),
            leading = leading,
            trailing = flip,
        )
    }
    RecorderDivider()
}

@Composable
internal fun RecorderDivider() {
    Box(Modifier.fillMaxWidth().height(CapTheme.hairline).background(CapTheme.colors.hairline))
}

@Composable
private fun RecorderActions(
    phase: RecorderVisualPhase,
    clock: String,
    shutterTitle: String?,
    screenshot: Boolean,
    enabled: Boolean,
    onShutter: () -> Unit,
    onPause: () -> Unit,
) {
    val colors = CapTheme.colors
    val active = phase == RecorderVisualPhase.Live || phase == RecorderVisualPhase.Paused
    val counting = phase == RecorderVisualPhase.Countdown
    val label =
        stringResource(
            when {
                active -> R.string.recorder_stop
                counting -> R.string.action_cancel
                screenshot -> R.string.recorder_take_screenshot
                else -> R.string.recorder_start
            }
        )
    val title =
        when {
            active -> stringResource(R.string.record_stop_short)
            counting -> label
            else -> shutterTitle ?: label
        }
    Row(
        Modifier.fillMaxWidth()
            .padding(horizontal = CapTheme.compactMargin)
            .padding(top = 20.dp, bottom = 12.dp),
        horizontalArrangement = Arrangement.spacedBy(12.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        if (active) {
            val paused = phase == RecorderVisualPhase.Paused
            val pause =
                stringResource(if (paused) R.string.recorder_resume else R.string.recorder_pause)
            val background = if (paused) colors.action else colors.panel
            val foreground = if (paused) colors.onAction else colors.onCanvas
            Row(
                Modifier.weight(1f)
                    .heightIn(min = 64.dp)
                    .clip(RoundedCornerShape(16.dp))
                    .background(background)
                    .clickable(role = Role.Button, onClick = onPause)
                    .semantics { contentDescription = pause }
                    .padding(horizontal = 8.dp),
                horizontalArrangement = Arrangement.spacedBy(8.dp, Alignment.CenterHorizontally),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                RecorderIcon(
                    if (paused) R.drawable.ic_cap_play else R.drawable.ic_cap_pause,
                    foreground,
                )
                Text(
                    stringResource(
                        if (paused) R.string.record_resume_short else R.string.record_pause_short
                    ),
                    style = CapType.control,
                    color = foreground,
                    textAlign = TextAlign.Center,
                )
            }
        }
        val ink = if (enabled && !active && !counting) colors.onAction else colors.onCanvas
        val fill = if (enabled && !active && !counting) colors.action else colors.panel
        val shape = RoundedCornerShape(16.dp)
        Row(
            Modifier.weight(1f)
                .heightIn(min = 64.dp)
                .shadow(
                    if (active || counting || !enabled) 0.dp else 4.dp,
                    shape,
                    ambientColor = colors.action,
                    spotColor = colors.action,
                )
                .clip(shape)
                .background(fill)
                .testTag("recorder-shutter")
                .clickable(
                    enabled = enabled,
                    role = Role.Button,
                    onClickLabel = title,
                    onClick = onShutter,
                )
                .semantics {
                    contentDescription = label
                    if (active) stateDescription = clock
                }
                .padding(horizontal = 12.dp, vertical = 8.dp),
            horizontalArrangement = Arrangement.spacedBy(12.dp, Alignment.CenterHorizontally),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            when {
                active ->
                    Box(
                        Modifier.size(16.dp)
                            .clip(RoundedCornerShape(3.dp))
                            .background(colors.playhead)
                    )
                counting -> RecorderIcon(R.drawable.ic_cap_close, ink)
                screenshot -> RecorderIcon(R.drawable.ic_photo_camera, ink)
                else ->
                    Canvas(Modifier.size(26.dp)) {
                        drawCircle(
                            ink,
                            radius = size.width / 2f - 1.dp.toPx(),
                            style = Stroke(2.dp.toPx()),
                        )
                        drawCircle(ink, radius = 7.dp.toPx())
                    }
            }
            Text(title, style = CapType.control, color = ink, textAlign = TextAlign.Center)
        }
    }
}
