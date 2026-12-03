package so.cap.mobile.features.studio

import androidx.activity.compose.BackHandler
import androidx.annotation.DrawableRes
import androidx.annotation.StringRes
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.core.animateDpAsState
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.slideInVertically
import androidx.compose.animation.slideOutVertically
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.IconButtonDefaults
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.NavigationBar
import androidx.compose.material3.NavigationBarItem
import androidx.compose.material3.NavigationBarItemDefaults
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import so.cap.kit.StudioZoom
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.features.edit.Filmstrip

private val Bar = Color(0xFF101012)

private enum class ToolItem(
    val tool: StudioEditorModel.Tool,
    @DrawableRes val icon: Int,
    @StringRes val label: Int,
) {
    Clips(StudioEditorModel.Tool.CLIPS, R.drawable.ic_content_cut, R.string.studio_tool_clips),
    Background(
        StudioEditorModel.Tool.BACKGROUND,
        R.drawable.ic_wallpaper,
        R.string.studio_tool_background,
    ),
    Camera(StudioEditorModel.Tool.CAMERA, R.drawable.ic_videocam, R.string.studio_tool_camera),
    Zoom(StudioEditorModel.Tool.ZOOM, R.drawable.ic_zoom_in, R.string.studio_tool_zoom),
    Captions(
        StudioEditorModel.Tool.CAPTIONS,
        R.drawable.ic_closed_caption,
        R.string.studio_tool_captions,
    ),
}

@Composable
fun StudioEditorScreen(
    model: StudioEditorModel,
    filmstrip: Filmstrip?,
    onClose: () -> Unit,
    onSuggestZooms: () -> Unit,
    onExport: () -> Unit,
    camera: (@Composable (Modifier) -> Unit)?,
    overlay: (@Composable (Modifier) -> Unit)?,
    captions: @Composable (Modifier) -> Unit,
    screen: @Composable (Modifier) -> Unit,
) {
    BackHandler(onBack = onClose)
    val project = model.shown
    val aspect = project.recording.screen.width.toFloat() / project.recording.screen.height
    CapTheme(darkTheme = true) {
        Column(
            Modifier.fillMaxSize()
                .background(Color.Black)
                .windowInsetsPadding(WindowInsets.safeDrawing)
                .testTag("studio-editor")
        ) {
            TopBar(model, onClose, onExport)
            AspectChips(
                options = ExportFormat.SINGLE,
                selected = ExportFormat.of(model.reframe),
                tag = "studio-aspect",
                onSelect = { model.showReframe(it.aspects.single()) },
                modifier = Modifier.fillMaxWidth().padding(horizontal = 20.dp),
            )
            val zooming = model.tool == StudioEditorModel.Tool.ZOOM
            val selectedZoom = model.selectedZoom?.let { project.zoomSegments.getOrNull(it) }
            StudioStage(
                project = project,
                zoom =
                    if (zooming && selectedZoom != null && !model.isPlaying) StudioZoom.NONE
                    else model.zoom,
                modifier =
                    Modifier.weight(1f)
                        .fillMaxWidth()
                        .padding(horizontal = 20.dp, vertical = 12.dp),
                focus = selectedZoom?.takeIf { zooming && !model.isPlaying },
                onTapScreen = if (zooming && selectedZoom != null) model::focusZoom else null,
                onMoveCamera = {
                    model.changeShown(project.copy(camera = project.camera.copy(position = it)))
                },
                camera = camera,
                overlay = overlay,
                insets = model.insets,
                screen = screen,
            )
            val panelHeight by animateDpAsState(model.tool.panelHeight.dp, label = "panel-height")
            AnimatedContent(
                targetState = model.tool,
                transitionSpec = {
                    (fadeIn() + slideInVertically { it / 8 }) togetherWith
                        (fadeOut() + slideOutVertically { it / 8 })
                },
                modifier = Modifier.fillMaxWidth().height(panelHeight),
                label = "studio-panel",
            ) { tool ->
                val scroll =
                    Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(top = 8.dp)
                when (tool) {
                    StudioEditorModel.Tool.CLIPS -> ClipsPanel(model, filmstrip, aspect, scroll)
                    StudioEditorModel.Tool.BACKGROUND ->
                        BackgroundPanel(
                            background = project.background,
                            onChange = { model.changeShown(project.copy(background = it)) },
                            onAdjust = { model.adjustShown(project.copy(background = it)) },
                            onAdjusted = model::finishAdjusting,
                            modifier = scroll,
                            aspectRatio = project.aspectRatio.takeIf { model.reframe == null },
                            onAspectRatio = { model.change(project.copy(aspectRatio = it)) },
                            statusBarKnown = project.recording.insets.isNotEmpty(),
                        )
                    StudioEditorModel.Tool.CAMERA ->
                        CameraPanel(
                            camera = project.camera,
                            hasCamera = project.recording.camera != null,
                            onChange = { model.changeShown(project.copy(camera = it)) },
                            onAdjust = { model.adjustShown(project.copy(camera = it)) },
                            onAdjusted = model::finishAdjusting,
                            modifier = scroll,
                        )
                    StudioEditorModel.Tool.ZOOM ->
                        ZoomPanel(model, filmstrip, aspect, onSuggestZooms, scroll)
                    StudioEditorModel.Tool.CAPTIONS -> captions(scroll)
                }
            }
            ToolBar(model)
        }
    }
}

@Composable
private fun TopBar(model: StudioEditorModel, onClose: () -> Unit, onExport: () -> Unit) {
    Row(
        Modifier.fillMaxWidth().padding(start = 8.dp, end = 16.dp, top = 4.dp, bottom = 4.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        BarIcon(R.drawable.ic_close, R.string.studio_close, true, onClose)
        Text(
            stringResource(R.string.studio_title),
            Modifier.weight(1f).padding(start = 4.dp),
            style = MaterialTheme.typography.titleMedium,
            color = Color.White,
        )
        BarIcon(R.drawable.ic_undo, R.string.studio_undo, model.canUndo, model::undo)
        BarIcon(R.drawable.ic_redo, R.string.studio_redo, model.canRedo, model::redo)
        Button(
            onClick = onExport,
            modifier = Modifier.padding(start = 6.dp).testTag("studio-export"),
            colors =
                ButtonDefaults.buttonColors(
                    containerColor = CapTheme.colors.blue,
                    contentColor = Color.White,
                ),
        ) {
            Text(stringResource(R.string.studio_export), fontWeight = FontWeight.SemiBold)
        }
    }
}

@Composable
private fun BarIcon(
    @DrawableRes icon: Int,
    @StringRes label: Int,
    enabled: Boolean,
    onClick: () -> Unit,
) {
    IconButton(
        onClick = onClick,
        enabled = enabled,
        colors =
            IconButtonDefaults.iconButtonColors(
                contentColor = Color.White,
                disabledContentColor = Color.White.copy(alpha = 0.3f),
            ),
    ) {
        Icon(
            painterResource(icon),
            contentDescription = stringResource(label),
            modifier = Modifier.size(22.dp),
        )
    }
}

@Composable
private fun ToolBar(model: StudioEditorModel) {
    val haptics = LocalHapticFeedback.current
    NavigationBar(containerColor = Bar, windowInsets = WindowInsets(0, 0, 0, 0)) {
        ToolItem.entries.forEach { item ->
            NavigationBarItem(
                selected = model.tool == item.tool,
                onClick = {
                    if (model.tool != item.tool)
                        haptics.performHapticFeedback(HapticFeedbackType.SegmentTick)
                    model.choose(item.tool)
                },
                icon = { Icon(painterResource(item.icon), contentDescription = null) },
                label = { Text(stringResource(item.label)) },
                colors =
                    NavigationBarItemDefaults.colors(
                        selectedIconColor = Color.Black,
                        selectedTextColor = Color.White,
                        indicatorColor = Color.White,
                        unselectedIconColor = Color.White.copy(alpha = 0.7f),
                        unselectedTextColor = Color.White.copy(alpha = 0.7f),
                    ),
                modifier = Modifier.testTag("studio-tool-" + item.name.lowercase()),
            )
        }
    }
}

private val StudioEditorModel.Tool.panelHeight: Int
    get() =
        when (this) {
            StudioEditorModel.Tool.CLIPS -> 150
            StudioEditorModel.Tool.ZOOM -> 256
            StudioEditorModel.Tool.BACKGROUND -> 300
            StudioEditorModel.Tool.CAMERA -> 290
            StudioEditorModel.Tool.CAPTIONS -> 290
        }
