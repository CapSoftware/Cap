package so.cap.mobile.features.studio

import androidx.activity.compose.BackHandler
import androidx.annotation.DrawableRes
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.background
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import java.util.Locale
import so.cap.kit.CapFormat
import so.cap.kit.CaptionTrack
import so.cap.kit.StatusBars
import so.cap.kit.StudioChange
import so.cap.kit.StudioZoom
import so.cap.kit.ZoomSegment
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapPanelScaffold
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.monospacedDigit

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
    onRetrySave: (() -> Unit)? = null,
    media: TimelineMedia? = null,
    captionTrack: CaptionTrack? = null,
    screen: @Composable (Modifier) -> Unit,
) {
    var expanded by remember(model) { mutableStateOf(false) }
    val tray =
        when {
            export.isOpen -> EditorTray.OUTPUT
            expanded -> EditorTray.PREVIEW
            model.tool != null -> EditorTray.PANEL
            else -> EditorTray.TOOLS
        }
    val exporting = export.isOpen && export.stage == StudioExportModel.Stage.EXPORTING
    val back: () -> Unit = {
        when {
            exporting -> export.cancel()
            export.isOpen -> export.dismiss()
            expanded -> expanded = false
            model.tool != null -> model.closePanel()
            model.selection != TimelineSelection.Nothing -> model.clearSelection()
            else -> onClose()
        }
    }
    BackHandler(enabled = !exporting, onBack = back)
    EditorWorkspace(
        tray = tray,
        video = true,
        tag = "studio-editor",
        header = {
            if (exporting) {
                Text(
                    stringResource(R.string.recorder_mode_studio_short),
                    style = CapType.panelHeading,
                    color = Color.White,
                )
            } else
                EditorHeader(
                    title = stringResource(R.string.recorder_mode_studio_short),
                    closeLabel = stringResource(R.string.studio_close),
                    onClose = back,
                    canUndo = model.canUndo,
                    canRedo = model.canRedo,
                    onUndo = model::undo,
                    onRedo = model::redo,
                    actionLabel = stringResource(R.string.studio_export),
                    actionTag = "studio-export",
                    onAction = onExport.takeUnless { export.isOpen },
                    undoLabel = undoLabel(model.undoChange),
                    redoLabel = redoLabel(model.redoChange),
                    actionIcon = CapIcons.ArrowUp,
                )
        },
        media = { layout ->
            Column(Modifier.fillMaxSize()) {
                val opacity by
                    animateFloatAsState(
                        targetValue = if (exporting) 0.45f else 1f,
                        animationSpec = CapMotion.fade(),
                        label = "studio preview export opacity",
                    )
                PreviewFrame(
                    model = model,
                    expanded = expanded,
                    cameraMovable =
                        !export.isOpen &&
                            !expanded &&
                            (model.tool == null || model.tool == StudioEditorModel.Tool.CAMERA),
                    camera = camera,
                    overlay = overlay,
                    screen = screen,
                    modifier =
                        Modifier.weight(1f)
                            .fillMaxWidth()
                            .padding(horizontal = 16.dp)
                            .alpha(opacity)
                            .testTag("studio-preview"),
                )
                if (layout.transport > 0.dp) {
                    PlaybackRow(
                        model,
                        expanded,
                        { expanded = !expanded },
                        Modifier.height(layout.transport),
                        export.isOpen,
                    )
                    if (!expanded) {
                        StudioTimeline(
                            model = model,
                            media = media,
                            captions = captionTrack,
                            interactive = !export.isOpen,
                            modifier = Modifier.fillMaxWidth().height(layout.timeline),
                        )
                    }
                }
                if (onRetrySave != null && !expanded && !export.isOpen) {
                    Row(
                        Modifier.fillMaxWidth()
                            .background(CapTheme.colors.selectedTray)
                            .padding(horizontal = 20.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Text(
                            stringResource(R.string.studio_save_failed),
                            Modifier.weight(1f),
                            color = Color.White,
                            style = CapType.secondary,
                        )
                        EditorAction(
                            stringResource(R.string.editor_retry),
                            onRetrySave,
                            foreground = CapTheme.colors.link,
                        )
                    }
                }
            }
        },
        tools = {
            val tool = model.tool
            val zoom = model.selectedZoom?.let { model.project.zoomSegments.getOrNull(it) }
            key(tray, tool, model.activeClip, model.selectedZoom) {
                when {
                    export.isOpen ->
                        exportContent(
                            Modifier.fillMaxSize()
                                .padding(horizontal = 20.dp, vertical = 12.dp)
                                .testTag("studio-export-panel")
                        )
                    tool != null ->
                        Box(
                            Modifier.fillMaxSize()
                                .verticalScroll(rememberScrollState())
                                .padding(horizontal = 20.dp, vertical = 8.dp)
                                .testTag("studio-panel")
                        ) {
                            StudioPanel(model, tool, onSuggestZooms, captions, cleanup)
                        }
                    model.activeClip != null -> ClipActions(model)
                    zoom != null -> ZoomActions(model, zoom)
                    else -> RootToolRow(model)
                }
            }
        },
    )
}

@Composable
private fun PreviewFrame(
    model: StudioEditorModel,
    expanded: Boolean,
    cameraMovable: Boolean,
    camera: (@Composable (Modifier) -> Unit)?,
    overlay: (@Composable (Modifier) -> Unit)?,
    screen: @Composable (Modifier) -> Unit,
    modifier: Modifier = Modifier,
) {
    val project = model.shown
    val zooming = !expanded && model.tool == StudioEditorModel.Tool.ZOOM
    val selectedZoom =
        model.selectedZoom
            ?.let { project.zoomSegments.getOrNull(it) }
            ?.takeIf { zooming && !model.isPlaying && it.contains(model.outputTime) }
    val previewBar = LocalStatusBarPreview.current.value
    StudioStage(
        project =
            if (previewBar) project.copy(background = project.background.withCleanStatusBar())
            else project,
        zoom = if (selectedZoom == null && !previewBar) model.zoom else StudioZoom.NONE,
        modifier = modifier,
        focus = selectedZoom,
        onTapScreen = if (selectedZoom != null) model::focusZoom else null,
        onDragScreen = if (selectedZoom != null) model::adjustZoom else null,
        onDragFinished = if (selectedZoom != null) model::finishAdjusting else null,
        onMoveCamera =
            if (cameraMovable) {
                { model.changeShown(project.copy(camera = project.camera.copy(position = it))) }
            } else null,
        highlightCamera = !expanded && model.tool == StudioEditorModel.Tool.CAMERA,
        camera = camera,
        overlay = overlay,
        insets = model.insets,
        screen = screen,
    )
}

@Composable
private fun PlaybackRow(
    model: StudioEditorModel,
    expanded: Boolean,
    onExpand: () -> Unit,
    modifier: Modifier,
    output: Boolean,
) {
    val current by remember(model) { derivedStateOf { CapFormat.timestamp(model.outputTime) } }
    val total by
        remember(model) {
            derivedStateOf { CapFormat.timestamp(model.displayedTimeline.outputDuration) }
        }
    val compact = LocalDensity.current.fontScale > 1.3f || current.length > 5
    Row(
        modifier.fillMaxWidth().padding(start = 20.dp, end = 16.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        val play = !model.isPlaying
        if (!output)
            IconButton(
                onClick = model::togglePlay,
                enabled = !model.previewUnavailable,
                modifier =
                    Modifier.size(48.dp)
                        .clip(CircleShape)
                        .background(
                            if (model.tool == null) Color.White else CapTheme.colors.selectedTray
                        ),
            ) {
                Icon(
                    painterResource(if (play) CapIcons.Play else CapIcons.Pause),
                    stringResource(if (play) R.string.player_play else R.string.player_pause),
                    Modifier.size(24.dp).alpha(if (model.previewUnavailable) 0.35f else 1f),
                    tint = if (model.tool == null) CapTheme.colors.viewer else Color.White,
                )
            }
        Row(
            Modifier.weight(1f).horizontalScroll(rememberScrollState()).semantics(
                mergeDescendants = true
            ) {},
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(
                current,
                color = Color.White,
                style = if (compact) CapType.control.monospacedDigit() else CapType.mediaTime,
            )
            Text(
                stringResource(R.string.studio_time_total, total),
                color = CapTheme.colors.onCanvasSecondary,
                style = CapType.bodyText.monospacedDigit(),
            )
        }
        if (!output)
            EditorIcon(
                if (expanded) CapIcons.Close else CapIcons.Fullscreen,
                stringResource(
                    if (expanded) R.string.player_close_fullscreen else R.string.player_fullscreen
                ),
                true,
                onExpand,
            )
    }
}

@Composable
private fun RootToolRow(model: StudioEditorModel) {
    val tools =
        listOf(
            StudioEditorModel.Tool.ZOOM,
            StudioEditorModel.Tool.CAMERA,
            StudioEditorModel.Tool.CAPTIONS,
            StudioEditorModel.Tool.BACKGROUND,
            StudioEditorModel.Tool.FRAME,
            StudioEditorModel.Tool.REFRAME,
            StudioEditorModel.Tool.CLEANUP,
        )
    val clips =
        EditorTool(
            stringResource(R.string.studio_tool_clips),
            CapIcons.Cut,
            "studio-tool-clips",
        ) {
            if (model.isPlaying) model.pause()
            model.select(model.timeline.locate(model.outputTime)?.index)
        }
    val items = tools.associateWith { tool ->
        EditorTool(
            label = toolLabel(tool),
            icon = toolIcon(tool),
            tag = "studio-tool-" + tool.name.lowercase(Locale.ROOT),
            badge =
                model.project.zoomSegments
                    .count { it.suggested || it.cause != null }
                    .takeIf {
                        tool == StudioEditorModel.Tool.ZOOM &&
                            it > 0 &&
                            model.project.zoomsSuggested
                    }
                    ?.toString(),
        ) {
            model.choose(tool)
        }
    }
    BoxWithConstraints(Modifier.fillMaxWidth()) {
        if (maxWidth <= 360.dp || LocalDensity.current.fontScale > 1.3f) {
            CompactEditorTools(
                primary =
                    listOf(
                        clips,
                        items.getValue(StudioEditorModel.Tool.ZOOM),
                        items.getValue(StudioEditorModel.Tool.CAMERA),
                        items.getValue(StudioEditorModel.Tool.CAPTIONS),
                        items.getValue(StudioEditorModel.Tool.FRAME),
                    ),
                secondary =
                    listOf(
                        items.getValue(StudioEditorModel.Tool.BACKGROUND),
                        items.getValue(StudioEditorModel.Tool.REFRAME),
                        items.getValue(StudioEditorModel.Tool.CLEANUP),
                    ),
                columns = 3,
                tag = "studio",
            )
        } else {
            EditorTools(
                listOf(clips) + items.values,
                maximumColumns = 4,
                height = 68.dp,
                modifier = Modifier.testTag("studio-tool-row"),
            )
        }
    }
}

@Composable
private fun ClipActions(model: StudioEditorModel) {
    val index = model.activeClip ?: return
    val now by remember(model) { derivedStateOf { CapFormat.timestamp(model.outputTime) } }
    val splits by
        remember(model, index) {
            derivedStateOf {
                model.canSplit && model.timeline.locate(model.outputTime)?.index == index
            }
        }
    val timeline = model.displayedTimeline
    val start = timeline.outputStarts[index]
    val end = start + timeline.clips[index].outputDuration
    Column(
        Modifier.fillMaxSize()
            .verticalScroll(rememberScrollState())
            .padding(horizontal = 20.dp, vertical = 8.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
            FlowRow(Modifier.weight(1f), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                Text(
                    stringResource(R.string.studio_clip_number, index + 1),
                    style = CapType.panelHeading,
                    color = Color.White,
                    modifier = Modifier.align(Alignment.CenterVertically),
                )
                Text(
                    stringResource(
                        R.string.studio_clip_range,
                        CapFormat.timestamp(start),
                        CapFormat.timestamp(end),
                    ),
                    style = CapType.secondary.monospacedDigit(),
                    color = CapTheme.colors.onCanvasSecondary,
                    modifier = Modifier.align(Alignment.CenterVertically),
                )
            }
            EditorAction(
                stringResource(R.string.cap_done),
                model::clearSelection,
                Modifier.testTag("studio-clip-done"),
                foreground = CapTheme.colors.link,
            )
        }
        FlowRow(
            Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            EditorAction(
                stringResource(R.string.studio_split_at, now),
                model::split,
                Modifier.weight(1f).testTag("studio-split"),
                enabled = splits,
                icon = CapIcons.Cut,
                background = CapTheme.colors.selectedTray,
            )
            EditorAction(
                stringResource(R.string.studio_delete_clip),
                model::deleteSelected,
                Modifier.weight(1f).testTag("studio-delete-clip"),
                enabled = model.canDelete,
                icon = CapIcons.Delete,
                foreground = Color(0xFFFFCDD7),
            )
        }
    }
}

@Composable
private fun ZoomActions(model: StudioEditorModel, zoom: ZoomSegment) {
    Column(
        Modifier.fillMaxSize()
            .verticalScroll(rememberScrollState())
            .padding(horizontal = 20.dp, vertical = 8.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
            FlowRow(Modifier.weight(1f), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                Text(
                    stringResource(
                        if (zoom.suggested) R.string.timeline_suggested_zoom
                        else R.string.zoom_amount
                    ),
                    style = CapType.panelHeading,
                    color = Color.White,
                    modifier = Modifier.align(Alignment.CenterVertically),
                )
                Text(
                    stringResource(
                        R.string.studio_clip_range,
                        CapFormat.timestamp(zoom.start),
                        CapFormat.timestamp(zoom.end),
                    ),
                    style = CapType.secondary.monospacedDigit(),
                    color = CapTheme.colors.onCanvasSecondary,
                    modifier = Modifier.align(Alignment.CenterVertically),
                )
            }
            EditorAction(
                stringResource(R.string.cap_done),
                model::clearSelection,
                Modifier.testTag("studio-zoom-done"),
                foreground = CapTheme.colors.link,
            )
        }
        FlowRow(
            Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            if (zoom.suggested)
                EditorAction(
                    stringResource(R.string.zoom_keep),
                    model::keepZoom,
                    Modifier.weight(1f).testTag("studio-zoom-keep"),
                    background = CapTheme.colors.selectedTray,
                )
            EditorAction(
                stringResource(R.string.timeline_adjust_zoom),
                { model.choose(StudioEditorModel.Tool.ZOOM) },
                Modifier.weight(1f).testTag("studio-zoom-adjust"),
                icon = CapIcons.Zoom,
                background = CapTheme.colors.selectedTray,
            )
            EditorAction(
                stringResource(R.string.timeline_delete_zoom),
                model::deleteZoom,
                Modifier.weight(1f).testTag("studio-zoom-delete"),
                icon = CapIcons.Delete,
            )
        }
    }
}

@Composable
private fun undoLabel(change: StudioChange?): String =
    if (change == null) stringResource(R.string.studio_undo)
    else stringResource(R.string.timeline_undo_change, changeName(change))

@Composable
private fun redoLabel(change: StudioChange?): String =
    if (change == null) stringResource(R.string.studio_redo)
    else stringResource(R.string.timeline_redo_change, changeName(change))

@Composable private fun changeName(change: StudioChange): String = stringResource(change.label)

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
                    needsConfirmation =
                        project.recording.insets.any { it.insets.statusBarMayBeAbsent },
                    statusBarKnown =
                        model.insets?.let {
                            StatusBars.geometry(it.insets, project.recording.screen)
                        } != null,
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
        StudioEditorModel.Tool.BACKGROUND -> CapIcons.Background
        StudioEditorModel.Tool.CAMERA -> CapIcons.CameraBubble
        StudioEditorModel.Tool.ZOOM -> CapIcons.Zoom
        StudioEditorModel.Tool.FRAME -> CapIcons.Frame
        StudioEditorModel.Tool.REFRAME -> CapIcons.Reframe
        StudioEditorModel.Tool.CAPTIONS -> CapIcons.Captions
        StudioEditorModel.Tool.CLEANUP -> CapIcons.Cleanup
    }
