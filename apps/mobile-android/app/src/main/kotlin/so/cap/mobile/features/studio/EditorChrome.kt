package so.cap.mobile.features.studio

import androidx.annotation.DrawableRes
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.LocalContentColor
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.SheetValue
import androidx.compose.material3.Text
import androidx.compose.material3.rememberBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.MutableState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.platform.LocalWindowInfo
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import so.cap.kit.BackgroundConfiguration
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapIconButton
import so.cap.mobile.designsystem.CapPanelScaffold
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapTopBar
import so.cap.mobile.designsystem.CapType

internal enum class EditorTray {
    TOOLS,
    PANEL,
    WORDS,
    OUTPUT,
    PREVIEW,
}

internal class EditorLayout(
    width: Dp,
    height: Dp,
    tray: EditorTray,
    video: Boolean,
    fontScale: Float,
) {
    private val expanded = tray == EditorTray.PREVIEW
    private val largeToolGrid = tray == EditorTray.TOOLS && fontScale > 1.3f
    private val short =
        height < 500.dp || (video && largeToolGrid && width < 560.dp && height < 544.dp)
    private val controls = video && (tray != EditorTray.OUTPUT || height >= 680.dp)
    val side = !expanded && width >= 560.dp && (short || width >= 900.dp)
    val bar = if (expanded) 0.dp else 68.dp
    val transport =
        when {
            !controls -> 0.dp
            short -> 52.dp
            tray != EditorTray.TOOLS && tray != EditorTray.PREVIEW -> 64.dp
            else -> 70.dp
        }
    val timeline =
        when {
            !controls || expanded || tray == EditorTray.WORDS -> 0.dp
            short -> 72.dp
            tray == EditorTray.PANEL || tray == EditorTray.OUTPUT -> 85.dp
            else -> 102.dp
        }
    val trayWidth = if (side) minOf(width * 0.48f, 440.dp) else width
    val trayHeight =
        when {
            expanded -> 0.dp
            side -> height - bar
            tray == EditorTray.WORDS -> (height - bar - transport) * WORDS_SHARE
            tray == EditorTray.OUTPUT && !controls -> maxOf(320.dp, height * 0.5f)
            tray == EditorTray.PANEL && !video -> height * if (fontScale > 1.3f) 0.7f else 0.48f
            tray == EditorTray.PANEL || tray == EditorTray.OUTPUT ->
                minOf(360.dp, maxOf(220.dp, height * 0.388f))
            largeToolGrid -> 216.dp
            video -> 136.dp
            else -> 162.dp
        }.coerceIn(
            0.dp,
            if (side) height - bar
            else (height - bar - transport - timeline - 88.dp).coerceAtLeast(0.dp),
        )
}

private const val WORDS_SHARE = 0.6f

@Composable
internal fun EditorWorkspace(
    tray: EditorTray,
    video: Boolean,
    tag: String,
    modifier: Modifier = Modifier,
    header: @Composable () -> Unit,
    media: @Composable (EditorLayout) -> Unit,
    tools: @Composable () -> Unit,
) {
    CapTheme(darkTheme = true) {
        BoxWithConstraints(
            modifier
                .fillMaxSize()
                .background(CapTheme.colors.viewer)
                .windowInsetsPadding(WindowInsets.safeDrawing)
                .testTag(tag)
        ) {
            val minimum =
                if (video && maxWidth < 560.dp && tray != EditorTray.PREVIEW) 380.dp else 264.dp
            val height = maxOf(minimum, maxHeight)
            val layout = EditorLayout(maxWidth, height, tray, video, LocalDensity.current.fontScale)
            val scroll =
                if (height > maxHeight) Modifier.verticalScroll(rememberScrollState()) else Modifier
            val shape = RoundedCornerShape(topStart = 20.dp, topEnd = 20.dp)
            val dock =
                Modifier.width(layout.trayWidth)
                    .height(layout.trayHeight)
                    .clip(shape)
                    .background(CapTheme.colors.tray)
            val preview = remember(tray) { mutableStateOf(false) }
            CompositionLocalProvider(LocalStatusBarPreview provides preview) {
                Column(Modifier.fillMaxWidth().then(scroll).height(height)) {
                    if (tray != EditorTray.PREVIEW) {
                        Box(
                            Modifier.fillMaxWidth().height(layout.bar),
                            contentAlignment = Alignment.Center,
                        ) {
                            header()
                        }
                    }
                    Row(Modifier.fillMaxWidth().weight(1f)) {
                        Box(Modifier.weight(1f).fillMaxHeight()) { media(layout) }
                        if (layout.side) Box(dock) { tools() }
                    }
                    if (!layout.side && tray != EditorTray.PREVIEW) Box(dock) { tools() }
                }
            }
        }
    }
}

internal val LocalStatusBarPreview =
    staticCompositionLocalOf<MutableState<Boolean>> { error("Missing editor workspace") }

internal fun BackgroundConfiguration.withCleanStatusBar() =
    copy(device = device.copy(cleanStatusBar = true))

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun CleanStatusBarRow(
    checked: Boolean,
    needsConfirmation: Boolean,
    onChange: (Boolean) -> Unit,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
) {
    var preview by LocalStatusBarPreview.current
    PanelSwitchRow(
        title = stringResource(R.string.device_status_bar),
        subtitle = stringResource(R.string.device_status_bar_detail),
        checked = checked && enabled,
        enabled = enabled,
        onChange = { if (it && needsConfirmation) preview = true else onChange(it) },
        modifier = modifier,
    )
    if (!preview) return
    val window = LocalWindowInfo.current.containerSize
    val maxHeight = with(LocalDensity.current) { window.height.toDp() * 0.45f }
    ModalBottomSheet(
        onDismissRequest = { preview = false },
        dragHandle = null,
        sheetState =
            rememberBottomSheetState(
                initialValue = SheetValue.Hidden,
                enabledValues = setOf(SheetValue.Hidden, SheetValue.Expanded),
            ),
        containerColor = CapTheme.colors.tray,
        contentColor = Color.White,
    ) {
        CapPanelScaffold(
            title = stringResource(R.string.device_status_bar_question),
            onDone = { preview = false },
            doneLabel = stringResource(R.string.action_cancel),
            modifier =
                Modifier.fillMaxWidth()
                    .heightIn(max = maxHeight)
                    .verticalScroll(rememberScrollState())
                    .padding(horizontal = 20.dp, vertical = 8.dp),
        ) {
            Text(stringResource(R.string.device_status_bar_warning), style = CapType.bodyText)
            Spacer(Modifier.height(16.dp))
            EditorAction(
                stringResource(R.string.device_status_bar_apply),
                {
                    preview = false
                    onChange(true)
                },
                Modifier.fillMaxWidth().testTag("apply-status-bar"),
                enabled = enabled,
                background = CapTheme.colors.action,
            )
        }
    }
}

@Composable
internal fun EditorHeader(
    title: String,
    closeLabel: String,
    onClose: () -> Unit,
    canUndo: Boolean,
    canRedo: Boolean,
    onUndo: () -> Unit,
    onRedo: () -> Unit,
    actionLabel: String,
    actionTag: String,
    onAction: (() -> Unit)?,
    @DrawableRes actionIcon: Int? = null,
) {
    BoxWithConstraints(Modifier.fillMaxWidth().padding(end = 8.dp)) {
        val room = maxWidth / LocalDensity.current.fontScale
        CompositionLocalProvider(LocalContentColor provides Color.White) {
            CapTopBar(
                modifier = Modifier.heightIn(min = 68.dp),
                title = title.takeIf { onAction == null || room >= 370.dp },
                navigation = { EditorIcon(R.drawable.ic_cap_close, closeLabel, true, onClose) },
            ) {
                if (onAction != null) {
                    EditorIcon(
                        R.drawable.ic_cap_undo,
                        stringResource(R.string.studio_undo),
                        canUndo,
                        onUndo,
                    )
                    EditorIcon(
                        R.drawable.ic_cap_redo,
                        stringResource(R.string.studio_redo),
                        canRedo,
                        onRedo,
                    )
                    Spacer(Modifier.width(8.dp))
                    EditorAction(
                        actionLabel,
                        onAction,
                        Modifier.testTag(actionTag),
                        icon = actionIcon.takeIf { room >= 370.dp },
                        background = CapTheme.colors.action,
                    )
                }
            }
        }
    }
}

@Composable
internal fun EditorIcon(
    @DrawableRes icon: Int,
    label: String,
    enabled: Boolean,
    onClick: () -> Unit,
) {
    CapIconButton(icon, label, onClick, Modifier.clip(RoundedCornerShape(50)), enabled, Color.White)
}

@Composable
private fun Modifier.editorPress(enabled: Boolean, onClick: () -> Unit): Modifier {
    var focused by remember { mutableStateOf(false) }
    val shape = RoundedCornerShape(12.dp)
    return clip(shape)
        .then(if (focused) Modifier.border(3.dp, CapTheme.colors.viewerFocus, shape) else Modifier)
        .onFocusChanged { focused = it.isFocused }
        .clickable(enabled = enabled, role = Role.Button, onClick = onClick)
}

@Composable
internal fun EditorAction(
    label: String,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
    @DrawableRes icon: Int? = null,
    background: Color = Color.Transparent,
    foreground: Color = Color.White,
) {
    val tint = foreground.copy(alpha = if (enabled) 1f else 0.45f)
    Row(
        modifier
            .heightIn(min = 48.dp)
            .widthIn(min = 48.dp)
            .editorPress(enabled, onClick)
            .background(background)
            .padding(horizontal = if (background == Color.Transparent) 4.dp else 16.dp),
        horizontalArrangement = Arrangement.spacedBy(8.dp, Alignment.CenterHorizontally),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        if (icon != null) Icon(painterResource(icon), null, Modifier.size(20.dp), tint = tint)
        Text(label, style = CapType.control, color = tint)
    }
}

internal class EditorTool(
    val label: String,
    @DrawableRes val icon: Int,
    val tag: String,
    val active: Boolean? = null,
    val badge: String? = null,
    val onClick: () -> Unit,
)

internal fun editorColumns(width: Dp, label: Dp, maximum: Int): Int =
    (width / maxOf(48.dp, label + 4.dp)).toInt().coerceIn(1, maximum)

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun CompactEditorTools(
    primary: List<EditorTool>,
    secondary: List<EditorTool>,
    columns: Int,
    tag: String,
) {
    var more by remember { mutableStateOf(false) }
    val opener =
        EditorTool(stringResource(R.string.editor_more), R.drawable.ic_more_horiz, "$tag-more") {
            more = true
        }
    EditorTools(primary + opener, columns, 68.dp, Modifier.testTag("$tag-tool-row"))
    if (more) {
        ModalBottomSheet(
            onDismissRequest = { more = false },
            containerColor = CapTheme.colors.tray,
            contentColor = Color.White,
        ) {
            CapPanelScaffold(
                stringResource(R.string.editor_more_tools),
                { more = false },
                Modifier.fillMaxWidth()
                    .verticalScroll(rememberScrollState())
                    .padding(horizontal = 20.dp, vertical = 8.dp),
            ) {
                secondary.forEach { tool ->
                    Row(
                        Modifier.fillMaxWidth()
                            .heightIn(min = 56.dp)
                            .testTag(tool.tag)
                            .semantics { tool.active?.let { selected = it } }
                            .editorPress(true) {
                                more = false
                                tool.onClick()
                            },
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(12.dp),
                    ) {
                        Icon(
                            painterResource(tool.icon),
                            null,
                            Modifier.size(22.dp),
                            tint = Color.White,
                        )
                        Text(
                            tool.label,
                            Modifier.weight(1f),
                            style = CapType.bodyText,
                            color = Color.White,
                        )
                        Icon(
                            painterResource(R.drawable.ic_arrow_forward),
                            null,
                            Modifier.size(18.dp),
                            tint = CapTheme.colors.link,
                        )
                    }
                }
            }
        }
    }
}

@Composable
internal fun EditorTools(
    tools: List<EditorTool>,
    maximumColumns: Int,
    height: Dp,
    modifier: Modifier = Modifier,
) {
    val measurer = rememberTextMeasurer()
    val haptics = LocalHapticFeedback.current
    val style = CapType.secondary
    val widest = tools.maxOf { measurer.measure(it.label, style, maxLines = 1).size.width }
    BoxWithConstraints(modifier.fillMaxSize().padding(horizontal = 14.dp)) {
        val columns =
            editorColumns(maxWidth, with(LocalDensity.current) { widest.toDp() }, maximumColumns)
        val verticalPadding =
            if (LocalDensity.current.fontScale > 1.3f && tools.size > 2 * columns) 0.dp else 6.dp
        Column(
            Modifier.fillMaxSize().verticalScroll(rememberScrollState()),
            verticalArrangement = Arrangement.Center,
        ) {
            tools.chunked(columns).forEach { row ->
                Row(Modifier.fillMaxWidth()) {
                    row.forEach { tool ->
                        val active = tool.active == true
                        val tint = if (active) CapTheme.colors.link else Color.White
                        Column(
                            Modifier.weight(1f)
                                .heightIn(min = height)
                                .testTag(tool.tag)
                                .semantics { tool.active?.let { selected = it } }
                                .editorPress(true) {
                                    haptics.performHapticFeedback(HapticFeedbackType.SegmentTick)
                                    tool.onClick()
                                }
                                .background(
                                    if (active) CapTheme.colors.selectedTray else Color.Transparent
                                )
                                .padding(vertical = verticalPadding, horizontal = 2.dp),
                            horizontalAlignment = Alignment.CenterHorizontally,
                            verticalArrangement =
                                Arrangement.spacedBy(4.dp, Alignment.CenterVertically),
                        ) {
                            Box(Modifier.fillMaxWidth(), contentAlignment = Alignment.Center) {
                                Icon(
                                    painterResource(tool.icon),
                                    null,
                                    Modifier.size(24.dp),
                                    tint = tint,
                                )
                                if (tool.badge != null) {
                                    Text(
                                        tool.badge,
                                        Modifier.align(Alignment.TopEnd)
                                            .background(
                                                CapTheme.colors.link,
                                                RoundedCornerShape(50),
                                            )
                                            .padding(horizontal = 5.dp),
                                        style = CapType.tinyLabel,
                                        color = CapTheme.colors.viewer,
                                    )
                                }
                            }
                            Text(tool.label, style = style, color = tint)
                        }
                    }
                    repeat(columns - row.size) { Spacer(Modifier.weight(1f)) }
                }
            }
        }
    }
}
