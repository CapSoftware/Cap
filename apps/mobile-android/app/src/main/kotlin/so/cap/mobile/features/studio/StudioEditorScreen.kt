package so.cap.mobile.features.studio

import android.view.ViewTreeObserver
import androidx.activity.compose.BackHandler
import androidx.activity.compose.LocalActivity
import androidx.annotation.DrawableRes
import androidx.compose.animation.core.animateDpAsState
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxScope
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.requiredSize
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.TransformOrigin
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.DpSize
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import androidx.core.view.WindowCompat
import java.util.Locale
import kotlin.math.floor
import so.cap.kit.CapFormat
import so.cap.kit.StudioZoom
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapEditorToolItem
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapPanelScaffold
import so.cap.mobile.designsystem.CapPrimaryButton
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.monospacedDigit

private val TOOL_TILE_HEIGHT = 56.dp
private val ToolTileMinWidth = 80.dp
private val ToolTilePadding = 6.dp
private val ToolRowPadding = 14.dp
private val EditorBackground = Color(0xFF111111)

@Composable
fun StudioEditorScreen(
    model: StudioEditorModel,
    onClose: () -> Unit,
    onSuggestZooms: () -> Unit,
    onExport: () -> Unit,
    export: StudioExportModel,
    exportContent: @Composable (Modifier) -> Unit,
    camera: (@Composable (Modifier) -> Unit)?,
    overlay: (@Composable (Modifier) -> Unit)?,
    captions: @Composable (Modifier) -> Unit,
    cleanup: @Composable (Modifier) -> Unit,
    screen: @Composable (Modifier) -> Unit,
) {
    val exportOpen = export.isOpen
    val exporting = export.stage == StudioExportModel.Stage.EXPORTING
    val panelOpen = model.tool != null || exportOpen
    val clipSelected = model.selectedClip != null
    BackHandler {
        when {
            exportOpen && exporting -> export.cancel()
            exportOpen -> export.dismiss()
            model.tool != null -> model.closePanel()
            clipSelected -> model.clearSelection()
            else -> onClose()
        }
    }
    LightStatusBarIcons()
    CapTheme(darkTheme = true) {
        BoxWithConstraints(
            Modifier.fillMaxSize()
                .background(EditorBackground)
                .windowInsetsPadding(WindowInsets.safeDrawing)
                .testTag("studio-editor")
        ) {
            val layout = EditorLayout.of(maxWidth, maxHeight)
            val previewScale by
                animateFloatAsState(
                    targetValue = if (panelOpen) 1f else layout.rootScale,
                    animationSpec = CapMotion.panel(),
                    label = "studio preview panel scale",
                )
            val previewOpacity by
                animateFloatAsState(
                    targetValue = if (exporting) 0.45f else 1f,
                    animationSpec = CapMotion.colour(),
                    label = "studio preview export opacity",
                )
            StudioTopBar(
                model,
                onClose,
                onExport,
                editingVisible = !export.outputOpen,
                modifier = Modifier.align(Alignment.TopCenter),
            )
            PreviewFrame(
                model = model,
                scale = previewScale,
                opacity = previewOpacity,
                cameraMovable = !export.outputOpen,
                width = layout.preview.width,
                height = layout.preview.height,
                camera = camera,
                overlay = overlay,
                screen = screen,
                modifier = Modifier.align(Alignment.TopCenter).offset(y = layout.previewTop),
            )
            if (!panelOpen) {
                PlaybackRow(
                    model = model,
                    modifier =
                        Modifier.align(Alignment.TopStart)
                            .offset(y = layout.timeTop)
                            .fillMaxWidth()
                            .padding(start = 24.dp, end = 12.dp),
                )
            }
            val timelineTop by
                animateDpAsState(
                    targetValue = if (panelOpen) layout.panelTimelineTop else layout.timelineTop,
                    animationSpec = CapMotion.panel(),
                    label = "studio timeline top",
                )
            val timelineHeight by
                animateDpAsState(
                    targetValue =
                        if (panelOpen) EditorLayout.PANEL_TIMELINE else EditorLayout.ROOT_TIMELINE,
                    animationSpec = CapMotion.panel(),
                    label = "studio timeline height",
                )
            if (!exportOpen) {
                StudioTimeline(
                    model = model,
                    big = !panelOpen,
                    modifier =
                        Modifier.align(Alignment.TopStart)
                            .padding(horizontal = 24.dp)
                            .offset { IntOffset(0, timelineTop.roundToPx()) }
                            .fillMaxWidth()
                            .height(timelineHeight),
                )
            }
            if (exportOpen) {
                Box(
                    Modifier.align(Alignment.TopStart)
                        .offset(y = layout.panelTop)
                        .fillMaxWidth()
                        .height(layout.panelHeight)
                        .verticalScroll(rememberScrollState())
                        .padding(start = 24.dp, end = 24.dp, bottom = 24.dp)
                        .testTag("studio-export-panel")
                ) {
                    exportContent(Modifier.fillMaxWidth())
                }
            } else if (panelOpen) {
                Box(
                    Modifier.align(Alignment.TopStart)
                        .offset(y = layout.panelTop)
                        .fillMaxWidth()
                        .height(layout.panelHeight)
                        .verticalScroll(rememberScrollState())
                        .padding(start = 24.dp, end = 24.dp, bottom = 24.dp)
                        .testTag("studio-panel")
                ) {
                    model.tool?.let { tool ->
                        StudioPanel(model, tool, onSuggestZooms, captions, cleanup)
                    }
                }
            } else if (clipSelected) {
                ClipActions(
                    model = model,
                    modifier =
                        Modifier.align(Alignment.TopStart)
                            .offset(y = layout.toolsTop)
                            .fillMaxWidth()
                            .height(TOOL_TILE_HEIGHT)
                            .padding(horizontal = 24.dp),
                )
            } else {
                RootToolRow(
                    model = model,
                    modifier =
                        Modifier.align(Alignment.TopStart)
                            .offset(y = layout.toolsTop)
                            .fillMaxWidth(),
                )
            }
        }
    }
}

/**
 * Where the editor's parts sit inside the safe area. The preview is laid out at its panel size and
 * scaled up by [rootScale] when no panel is open, so opening a panel shrinks it in place.
 */
internal class EditorLayout(
    val preview: DpSize,
    val rootScale: Float,
    val timeTop: Dp,
    val timelineTop: Dp,
    val toolsTop: Dp,
    val panelTimelineTop: Dp,
    val panelTop: Dp,
    val panelHeight: Dp,
) {
    val previewTop: Dp
        get() = TOP_BAR + GAP

    companion object {
        val TOP_BAR = 44.dp
        val ROOT_TIMELINE = 56.dp
        val PANEL_TIMELINE = 36.dp
        private val GAP = 14.dp
        private val TIME_ROW = 45.dp
        private val TIME_GAP = 11.dp
        private val TOOLS_GAP = 16.dp
        private val BOTTOM = 8.dp
        private val PANEL_GAP = 12.dp
        private val MIN_PANEL = 320.dp
        private val SIDE = 24.dp
        private val ROOT_PREVIEW = 580.dp
        private val PANEL_PREVIEW = 344.dp
        private const val ASPECT = 194f / 344f

        fun of(width: Dp, height: Dp): EditorLayout {
            val top = TOP_BAR + GAP
            val rootBelow = GAP + TIME_ROW + TIME_GAP + ROOT_TIMELINE + TOOLS_GAP + TOOL_TILE_HEIGHT
            val root =
                minOf(ROOT_PREVIEW, height - top - rootBelow - BOTTOM, (width - SIDE * 2) / ASPECT)
                    .coerceAtLeast(1.dp)
            val panel =
                minOf(
                        PANEL_PREVIEW,
                        root,
                        height - top - PANEL_GAP * 2 - PANEL_TIMELINE - MIN_PANEL,
                    )
                    .coerceAtLeast(1.dp)
            val timeTop = top + root + GAP
            val timelineTop = timeTop + TIME_ROW + TIME_GAP
            val panelTimelineTop = top + panel + PANEL_GAP
            val panelTop = panelTimelineTop + PANEL_TIMELINE + PANEL_GAP
            return EditorLayout(
                preview = DpSize(panel * ASPECT, panel),
                rootScale = root / panel,
                timeTop = timeTop,
                timelineTop = timelineTop,
                toolsTop = timelineTop + ROOT_TIMELINE + TOOLS_GAP,
                panelTimelineTop = panelTimelineTop,
                panelTop = panelTop,
                panelHeight = (height - panelTop).coerceAtLeast(0.dp),
            )
        }
    }
}

@Composable
private fun StudioTopBar(
    model: StudioEditorModel,
    onClose: () -> Unit,
    onExport: () -> Unit,
    editingVisible: Boolean,
    modifier: Modifier = Modifier,
) {
    Row(
        modifier =
            modifier
                .fillMaxWidth()
                .height(EditorLayout.TOP_BAR)
                .padding(start = 10.dp, end = 16.dp),
        horizontalArrangement = Arrangement.SpaceBetween,
        verticalAlignment = Alignment.CenterVertically,
    ) {
        IconButton(onClick = onClose) {
            Icon(
                painter = painterResource(R.drawable.ic_cap_close),
                contentDescription = stringResource(R.string.studio_close),
                modifier = Modifier.size(24.dp),
                tint = MaterialTheme.colorScheme.onSurface,
            )
        }
        if (editingVisible) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                BarIcon(R.drawable.ic_cap_undo, R.string.studio_undo, model.canUndo, model::undo)
                BarIcon(R.drawable.ic_cap_redo, R.string.studio_redo, model.canRedo, model::redo)
                CapPrimaryButton(
                    onClick = onExport,
                    modifier = Modifier.padding(start = 8.dp).testTag("studio-export"),
                    height = 44.dp,
                ) {
                    Text(stringResource(R.string.studio_export), style = CapType.bodyStrong)
                }
            }
        }
    }
}

@Composable
private fun BarIcon(
    @DrawableRes icon: Int,
    label: Int,
    enabled: Boolean,
    onClick: () -> Unit,
) {
    IconButton(onClick = onClick, enabled = enabled) {
        Icon(
            painter = painterResource(icon),
            contentDescription = stringResource(label),
            modifier = Modifier.size(22.dp),
            tint =
                if (enabled) MaterialTheme.colorScheme.onSurface else CapTheme.colors.mutedControl,
        )
    }
}

@Composable
private fun LightStatusBarIcons() {
    val window = LocalActivity.current?.window ?: return
    DisposableEffect(window) {
        val insets = WindowCompat.getInsetsController(window, window.decorView)
        val light = insets.isAppearanceLightStatusBars
        // The screen this was opened from restores its own icons when its exit transition ends.
        val keepLight = ViewTreeObserver.OnPreDrawListener {
            if (insets.isAppearanceLightStatusBars) insets.isAppearanceLightStatusBars = false
            true
        }
        insets.isAppearanceLightStatusBars = false
        window.decorView.viewTreeObserver.addOnPreDrawListener(keepLight)
        onDispose {
            window.decorView.viewTreeObserver.removeOnPreDrawListener(keepLight)
            insets.isAppearanceLightStatusBars = light
        }
    }
}

@Composable
private fun PreviewFrame(
    model: StudioEditorModel,
    scale: Float,
    opacity: Float,
    cameraMovable: Boolean,
    width: Dp,
    height: Dp,
    camera: (@Composable (Modifier) -> Unit)?,
    overlay: (@Composable (Modifier) -> Unit)?,
    screen: @Composable (Modifier) -> Unit,
    modifier: Modifier = Modifier,
) {
    val project = model.shown
    val zooming = model.tool == StudioEditorModel.Tool.ZOOM
    val selectedZoom = model.selectedZoom?.let { project.zoomSegments.getOrNull(it) }
    Box(modifier = modifier.requiredSize(width, height), contentAlignment = Alignment.Center) {
        Box(
            Modifier.fillMaxSize().graphicsLayer {
                scaleX = scale
                scaleY = scale
                alpha = opacity
                transformOrigin = TransformOrigin(0.5f, 0f)
            }
        ) {
            StudioStage(
                project = project,
                zoom =
                    if (zooming && selectedZoom != null && !model.isPlaying) StudioZoom.NONE
                    else model.zoom,
                modifier = Modifier.fillMaxSize(),
                focus = selectedZoom?.takeIf { zooming && !model.isPlaying },
                onTapScreen = if (zooming && selectedZoom != null) model::focusZoom else null,
                onDragScreen = if (zooming && selectedZoom != null) model::adjustZoom else null,
                onDragFinished =
                    if (zooming && selectedZoom != null) model::finishAdjusting else null,
                onMoveCamera =
                    if (cameraMovable) {
                        {
                            model.changeShown(
                                project.copy(camera = project.camera.copy(position = it))
                            )
                        }
                    } else {
                        null
                    },
                highlightCamera = model.tool == StudioEditorModel.Tool.CAMERA,
                camera = camera,
                overlay = overlay,
                insets = model.insets,
                screen = screen,
            )
        }
    }
}

@Composable
private fun PlaybackRow(model: StudioEditorModel, modifier: Modifier = Modifier) {
    Row(
        modifier = modifier.height(45.dp),
        horizontalArrangement = Arrangement.SpaceBetween,
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Row(verticalAlignment = Alignment.Bottom) {
            Text(
                CapFormat.timestamp(model.outputTime),
                color = MaterialTheme.colorScheme.onSurface,
                style = CapType.largeMetric.monospacedDigit(),
            )
            Text(
                stringResource(
                    R.string.studio_time_total,
                    CapFormat.timestamp(model.timeline.outputDuration),
                ),
                modifier = Modifier.padding(start = 8.dp, bottom = 3.dp),
                color = CapTheme.colors.textSecondary,
                style = CapType.body.monospacedDigit(),
            )
        }
        IconButton(onClick = model::togglePlay, enabled = !model.previewUnavailable) {
            Icon(
                painter =
                    painterResource(
                        if (model.isPlaying) R.drawable.ic_cap_pause else R.drawable.ic_cap_play
                    ),
                contentDescription =
                    stringResource(
                        if (model.isPlaying) R.string.player_pause else R.string.player_play
                    ),
                modifier = Modifier.size(26.dp).alpha(if (model.previewUnavailable) 0.35f else 1f),
                tint = MaterialTheme.colorScheme.onSurface,
            )
        }
    }
}

@Composable
private fun RootToolRow(model: StudioEditorModel, modifier: Modifier = Modifier) {
    val scroll = rememberScrollState()
    val tools = StudioEditorModel.Tool.entries
    val labels = tools.map { toolLabel(it) }
    val measurer = rememberTextMeasurer()
    val labelStyle = ToolLabelStyle
    val density = LocalDensity.current
    BoxWithConstraints(modifier.height(TOOL_TILE_HEIGHT).testTag("studio-tool-row")) {
        val widest =
            with(density) {
                labels.maxOf { measurer.measure(it, labelStyle, maxLines = 1).size.width }.toDp()
            }
        val tile =
            toolTileWidth(
                available = maxWidth - ToolRowPadding,
                natural = maxOf(ToolTileMinWidth, widest + ToolTilePadding * 2),
                count = tools.size,
            )
        Row(
            Modifier.fillMaxWidth().horizontalScroll(scroll).padding(horizontal = ToolRowPadding),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            tools.forEachIndexed { index, tool ->
                StudioToolTile(
                    label = labels[index],
                    icon = toolIcon(tool),
                    onClick = { model.choose(tool) },
                    modifier =
                        Modifier.width(tile)
                            .testTag("studio-tool-" + tool.name.lowercase(Locale.ROOT)),
                    badge =
                        model.project.zoomSegments.size
                            .takeIf { tool == StudioEditorModel.Tool.ZOOM && it > 0 }
                            ?.toString(),
                )
            }
        }
        if (scroll.canScrollBackward) ToolRowFade(Alignment.CenterStart, towardsEnd = false)
        if (scroll.canScrollForward) ToolRowFade(Alignment.CenterEnd, towardsEnd = true)
    }
}

/**
 * Tiles that all fit keep their natural width. Otherwise they widen just enough for the row to end
 * halfway through a tile under the fade, so there is always a visible tile to scroll towards.
 */
internal fun toolTileWidth(available: Dp, natural: Dp, count: Int): Dp {
    if (natural * count <= available) return natural
    val whole = floor(available / natural - 0.5f).toInt().coerceAtLeast(1)
    return available / (whole + 0.5f)
}

private val ToolLabelStyle = CapType.small.copy(fontWeight = FontWeight.Medium)

@Composable
private fun BoxScope.ToolRowFade(alignment: Alignment, towardsEnd: Boolean) {
    val clear = EditorBackground.copy(alpha = 0f)
    Box(
        Modifier.align(alignment)
            .width(48.dp)
            .fillMaxHeight()
            .background(
                Brush.horizontalGradient(
                    if (towardsEnd) listOf(clear, EditorBackground)
                    else listOf(EditorBackground, clear)
                )
            )
    )
}

@Composable
private fun StudioToolTile(
    label: String,
    @DrawableRes icon: Int,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    badge: String? = null,
) {
    Column(
        modifier
            .height(TOOL_TILE_HEIGHT)
            .clip(RoundedCornerShape(12.dp))
            .clickable(role = Role.Button, onClick = onClick)
            .padding(horizontal = ToolTilePadding),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.Center,
    ) {
        Box {
            Icon(
                painter = painterResource(icon),
                contentDescription = null,
                modifier = Modifier.size(24.dp),
                tint = CapTheme.colors.editorText,
            )
            if (badge != null) {
                Text(
                    badge,
                    modifier =
                        Modifier.align(Alignment.TopEnd)
                            .offset(x = 12.dp, y = (-6).dp)
                            .clip(RoundedCornerShape(999.dp))
                            .background(CapTheme.colors.blue)
                            .padding(horizontal = 5.dp),
                    color = Color.White,
                    style = CapType.tinyLabel.monospacedDigit(),
                    maxLines = 1,
                )
            }
        }
        Text(
            label,
            modifier = Modifier.padding(top = 6.dp),
            color = CapTheme.colors.editorText,
            style = ToolLabelStyle,
            maxLines = 1,
            softWrap = false,
        )
    }
}

@Composable
private fun ClipActions(model: StudioEditorModel, modifier: Modifier = Modifier) {
    Row(
        modifier = modifier,
        horizontalArrangement = Arrangement.SpaceBetween,
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Row(horizontalArrangement = Arrangement.spacedBy(26.dp)) {
            PanelTextButton(
                text =
                    stringResource(R.string.studio_split_at, CapFormat.timestamp(model.outputTime)),
                onClick = model::split,
                enabled = model.canSplit,
                tag = "studio-split",
            )
            PanelTextButton(
                text = stringResource(R.string.studio_delete_clip),
                onClick = model::deleteSelected,
                enabled = model.canDelete,
                tag = "studio-delete-clip",
            )
        }
        CapEditorToolItem(
            label = stringResource(R.string.cap_done),
            selected = false,
            onClick = model::clearSelection,
            modifier = Modifier.testTag("studio-clip-done"),
        )
    }
}

@Composable
private fun StudioPanel(
    model: StudioEditorModel,
    tool: StudioEditorModel.Tool,
    onSuggestZooms: () -> Unit,
    captions: @Composable (Modifier) -> Unit,
    cleanup: @Composable (Modifier) -> Unit,
) {
    if (tool == StudioEditorModel.Tool.CLEANUP) {
        cleanup(Modifier.fillMaxWidth())
        return
    }
    CapPanelScaffold(title = toolLabel(tool), onDone = model::closePanel) {
        val project = model.shown
        when (tool) {
            StudioEditorModel.Tool.BACKGROUND ->
                BackgroundPanel(
                    background = project.background,
                    onChange = { model.changeShown(project.copy(background = it)) },
                    onAdjust = { model.adjustShown(project.copy(background = it)) },
                    onAdjusted = model::finishAdjusting,
                    modifier = Modifier.fillMaxWidth(),
                    aspectRatio = project.aspectRatio.takeIf { model.reframe == null },
                    onAspectRatio = { model.changeShown(project.copy(aspectRatio = it)) },
                )
            StudioEditorModel.Tool.CAMERA ->
                CameraPanel(
                    camera = project.camera,
                    hasCamera = project.recording.camera != null,
                    onChange = { model.changeShown(project.copy(camera = it)) },
                    onAdjust = { model.adjustShown(project.copy(camera = it)) },
                    onAdjusted = model::finishAdjusting,
                    modifier = Modifier.fillMaxWidth(),
                )
            StudioEditorModel.Tool.ZOOM -> ZoomPanel(model, onSuggestZooms, Modifier.fillMaxWidth())
            StudioEditorModel.Tool.FRAME ->
                FramePanel(
                    device = project.background.device,
                    statusBarKnown = model.insets != null,
                    onChange = {
                        model.changeShown(
                            project.copy(background = project.background.copy(device = it))
                        )
                    },
                    modifier = Modifier.fillMaxWidth(),
                )
            StudioEditorModel.Tool.REFRAME -> ReframePanel(model, Modifier.fillMaxWidth())
            StudioEditorModel.Tool.CAPTIONS -> captions(Modifier.fillMaxWidth())
            StudioEditorModel.Tool.CLEANUP -> Unit
        }
    }
}

@Composable
private fun toolLabel(tool: StudioEditorModel.Tool): String =
    when (tool) {
        StudioEditorModel.Tool.BACKGROUND -> stringResource(R.string.studio_tool_background)
        StudioEditorModel.Tool.CAMERA -> stringResource(R.string.studio_tool_camera)
        StudioEditorModel.Tool.ZOOM -> stringResource(R.string.studio_tool_zoom)
        StudioEditorModel.Tool.FRAME -> stringResource(R.string.studio_tool_frame)
        StudioEditorModel.Tool.REFRAME -> stringResource(R.string.studio_tool_reframe)
        StudioEditorModel.Tool.CAPTIONS -> stringResource(R.string.studio_tool_captions)
        StudioEditorModel.Tool.CLEANUP -> stringResource(R.string.studio_tool_cleanup)
    }

@DrawableRes
private fun toolIcon(tool: StudioEditorModel.Tool): Int =
    when (tool) {
        StudioEditorModel.Tool.BACKGROUND -> R.drawable.ic_studio_background
        StudioEditorModel.Tool.CAMERA -> R.drawable.ic_studio_camera
        StudioEditorModel.Tool.ZOOM -> R.drawable.ic_studio_zoom
        StudioEditorModel.Tool.FRAME -> R.drawable.ic_studio_frame
        StudioEditorModel.Tool.REFRAME -> R.drawable.ic_studio_reframe
        StudioEditorModel.Tool.CAPTIONS -> R.drawable.ic_studio_captions
        StudioEditorModel.Tool.CLEANUP -> R.drawable.ic_studio_cleanup
    }
