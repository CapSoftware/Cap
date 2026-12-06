package so.cap.mobile.features.screenshot

import androidx.activity.compose.BackHandler
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.ScrollState
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.detectDragGestures
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.requiredSize
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.TransformOrigin
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.imageResource
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import kotlin.math.min
import kotlin.math.roundToInt
import so.cap.kit.Annotation
import so.cap.kit.AnnotationPoint
import so.cap.kit.AnnotationType
import so.cap.kit.BackgroundSource
import so.cap.kit.Screenshots
import so.cap.kit.Studio
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapColorSwatch
import so.cap.mobile.designsystem.CapEditorToolItem
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapPanelScaffold
import so.cap.mobile.designsystem.CapPrimaryButton
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapTickSlider
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.features.studio.DesignWallpaper
import so.cap.mobile.features.studio.Wallpaper
import so.cap.mobile.features.studio.drawDesignWallpaperSwatch
import so.cap.mobile.features.studio.gradientBrush

private val ROOT_TOOLS =
    listOf(
        ScreenshotEditorModel.Tool.ARROW,
        ScreenshotEditorModel.Tool.RECTANGLE,
        ScreenshotEditorModel.Tool.CIRCLE,
        ScreenshotEditorModel.Tool.TEXT,
        ScreenshotEditorModel.Tool.DRAW,
        ScreenshotEditorModel.Tool.BLUR,
        ScreenshotEditorModel.Tool.HIGHLIGHT,
        ScreenshotEditorModel.Tool.CROP,
        ScreenshotEditorModel.Tool.STYLE,
        ScreenshotEditorModel.Tool.PIXELATE,
    )

private const val ROOT_PREVIEW_SCALE = 1.9f
private const val PANEL_PREVIEW_SCALE = 1.1f
private const val PREVIEW_TOP_FRACTION = 96f / 915f
private const val PANEL_TOP_FRACTION = 500f / 915f

@Composable
fun ScreenshotEditorScreen(
    model: ScreenshotEditorModel,
    images: ScreenshotImages,
    onClose: () -> Unit,
    onDone: () -> Unit,
    modifier: Modifier = Modifier,
    sharePanel: (@Composable () -> Unit)? = null,
    onKeepEditing: () -> Unit = {},
) {
    val sharing = sharePanel != null
    BackHandler {
        when {
            sharing -> onKeepEditing()
            model.panel != null -> model.closePanel()
            else -> onClose()
        }
    }
    CapTheme(darkTheme = true) {
        BoxWithConstraints(
            modifier
                .fillMaxSize()
                .background(Color(0xFF111111))
                .windowInsetsPadding(WindowInsets.safeDrawing)
                .testTag("screenshot-editor")
        ) {
            val panelOpen = sharing || model.panel != null
            val largeText = (LocalDensity.current.fontScale - 1f).coerceIn(0f, 1f)
            val openPreviewScale = PANEL_PREVIEW_SCALE * (1f - largeText / 2f)
            val panelTop = PANEL_TOP_FRACTION - (120f / 915f) * largeText
            val motionScale by
                animateFloatAsState(
                    targetValue = if (panelOpen) openPreviewScale else ROOT_PREVIEW_SCALE,
                    animationSpec = CapMotion.panel(),
                    label = "screenshot preview panel scale",
                )
            EditorTopBar(
                canUndo = model.canUndo,
                canRedo = model.canRedo,
                sharing = sharing,
                onClose = onClose,
                onUndo = model::undo,
                onRedo = model::redo,
                onDone = {
                    model.finishText()
                    onDone()
                },
                modifier = Modifier.align(Alignment.TopCenter),
            )
            val designScale = min(maxWidth.value / 412f, maxHeight.value / 915f).coerceAtMost(1f)
            PreviewStage(
                model = model,
                images = images,
                scale = motionScale,
                width = (194f * designScale).dp,
                height = (344f * designScale).dp,
                gesturesEnabled = !sharing,
                modifier =
                    Modifier.align(Alignment.TopCenter)
                        .padding(top = maxHeight * PREVIEW_TOP_FRACTION),
            )
            if (panelOpen) {
                Box(
                    Modifier.align(Alignment.TopCenter)
                        .offset(y = maxHeight * panelTop)
                        .fillMaxWidth()
                        .height(maxHeight * (1f - panelTop))
                        .verticalScroll(rememberScrollState())
                        .padding(start = 24.dp, end = 24.dp, bottom = 24.dp)
                        .testTag("screenshot-panel")
                ) {
                    if (sharing) sharePanel()
                    else model.panel?.let { EditorToolPanel(model = model, tool = it) }
                }
            } else {
                RootToolRow(
                    selected = model.tool,
                    onChoose = model::choose,
                    modifier = Modifier.align(Alignment.BottomCenter).padding(bottom = 24.dp),
                )
            }
        }
    }
}

private fun Modifier.horizontalScrollFade(
    scrollState: ScrollState,
    color: Color,
): Modifier = drawWithContent {
    drawContent()
    val width = 28.dp.toPx().coerceAtMost(size.width / 2f)
    if (scrollState.canScrollBackward) {
        drawRect(
            brush =
                Brush.horizontalGradient(
                    0f to color,
                    1f to Color.Transparent,
                    startX = 0f,
                    endX = width,
                ),
            size = Size(width, size.height),
        )
    }
    if (scrollState.canScrollForward) {
        drawRect(
            brush =
                Brush.horizontalGradient(
                    0f to Color.Transparent,
                    1f to color,
                    startX = size.width - width,
                    endX = size.width,
                ),
            topLeft = Offset(size.width - width, 0f),
            size = Size(width, size.height),
        )
    }
}

@Composable
private fun EditorTopBar(
    canUndo: Boolean,
    canRedo: Boolean,
    sharing: Boolean,
    onClose: () -> Unit,
    onUndo: () -> Unit,
    onRedo: () -> Unit,
    onDone: () -> Unit,
    modifier: Modifier = Modifier,
) {
    Row(
        modifier = modifier.fillMaxWidth().height(56.dp).padding(horizontal = 12.dp),
        horizontalArrangement = Arrangement.SpaceBetween,
        verticalAlignment = Alignment.CenterVertically,
    ) {
        IconButton(onClick = onClose) {
            Icon(
                painter = painterResource(R.drawable.ic_cap_close),
                contentDescription = stringResource(R.string.screenshot_close),
                modifier = Modifier.size(24.dp),
                tint = MaterialTheme.colorScheme.onSurface,
            )
        }
        Row(verticalAlignment = Alignment.CenterVertically) {
            if (!sharing) {
                IconButton(onClick = onUndo, enabled = canUndo) {
                    Icon(
                        painter = painterResource(R.drawable.ic_cap_undo),
                        contentDescription = stringResource(R.string.screenshot_undo),
                        modifier = Modifier.size(22.dp),
                        tint =
                            if (canUndo) MaterialTheme.colorScheme.onSurface
                            else CapTheme.colors.mutedControl,
                    )
                }
                IconButton(onClick = onRedo, enabled = canRedo) {
                    Icon(
                        painter = painterResource(R.drawable.ic_cap_redo),
                        contentDescription = stringResource(R.string.screenshot_redo),
                        modifier = Modifier.size(22.dp),
                        tint =
                            if (canRedo) MaterialTheme.colorScheme.onSurface
                            else CapTheme.colors.mutedControl,
                    )
                }
                CapPrimaryButton(
                    onClick = onDone,
                    modifier = Modifier.padding(start = 8.dp).testTag("screenshot-done"),
                    height = 44.dp,
                ) {
                    Text(stringResource(R.string.screenshot_done), style = CapType.bodyStrong)
                }
            }
        }
    }
}

@Composable
private fun PreviewStage(
    model: ScreenshotEditorModel,
    images: ScreenshotImages,
    scale: Float,
    width: androidx.compose.ui.unit.Dp,
    height: androidx.compose.ui.unit.Dp,
    gesturesEnabled: Boolean,
    modifier: Modifier = Modifier,
) {
    Box(
        modifier = modifier.requiredSize(width = width, height = height),
        contentAlignment = Alignment.Center,
    ) {
        Box(
            Modifier.fillMaxSize().graphicsLayer {
                scaleX = scale
                scaleY = scale
                transformOrigin = TransformOrigin(0.5f, 0f)
            }
        ) {
            ScreenshotCanvas(model = model, images = images, gesturesEnabled = gesturesEnabled)
        }
    }
}

@Composable
private fun RootToolRow(
    selected: ScreenshotEditorModel.Tool,
    onChoose: (ScreenshotEditorModel.Tool) -> Unit,
    modifier: Modifier = Modifier,
) {
    val scrollState = rememberScrollState()
    Row(
        modifier =
            modifier
                .fillMaxWidth()
                .horizontalScrollFade(scrollState, MaterialTheme.colorScheme.background)
                .horizontalScroll(scrollState)
                .padding(horizontal = 24.dp)
                .testTag("screenshot-tool-row"),
        horizontalArrangement = Arrangement.spacedBy(26.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        ROOT_TOOLS.forEach { tool ->
            CapEditorToolItem(
                label = stringResource(tool.label),
                selected = tool == selected,
                onClick = { onChoose(tool) },
                modifier = Modifier.testTag("screenshot-tool-${tool.name.lowercase()}"),
            )
        }
    }
}

@Composable
private fun ScreenshotCanvas(
    model: ScreenshotEditorModel,
    images: ScreenshotImages,
    gesturesEnabled: Boolean,
) {
    val text = rememberTextMeasurer()
    val project = model.shown
    val wallpaper =
        (project.background.source as? BackgroundSource.Wallpaper)?.let { source ->
            Wallpaper.of(source.id)?.let { ImageBitmap.imageResource(it.image) }
        }
    BoxWithConstraints(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
        val density = LocalDensity.current
        val output =
            ScreenshotGeometry.fit(
                project,
                with(density) { Size(maxWidth.toPx(), maxHeight.toPx()) },
            )
        val geometry = ScreenshotGeometry.of(project, output)
        val slop = with(density) { 16.dp.toPx() } / geometry.scale
        fun image(offset: Offset): AnnotationPoint =
            geometry.toImage(offset).let { (x, y) -> AnnotationPoint(x, y) }
        var pressedAt by remember { mutableStateOf(Offset.Zero) }
        val gestures =
            if (gesturesEnabled) {
                Modifier.pointerInput(Unit) {
                        awaitEachGesture {
                            pressedAt = awaitFirstDown(requireUnconsumed = false).position
                        }
                    }
                    .pointerInput(model.tool, geometry.display) {
                        detectTapGestures { model.tap(image(it), slop) }
                    }
                    .pointerInput(model.tool, geometry.display) {
                        detectDragGestures(
                            onDragStart = { model.press(image(pressedAt), slop) },
                            onDragEnd = model::release,
                            onDragCancel = model::release,
                        ) { change, _ ->
                            change.consume()
                            model.drag(image(change.position))
                        }
                    }
            } else Modifier
        Canvas(
            Modifier.requiredSize(
                    with(density) { output.width.toFloat().toDp() },
                    with(density) { output.height.toFloat().toDp() },
                )
                .testTag("screenshot-canvas")
                .then(gestures)
        ) {
            drawScreenshot(project, images, wallpaper, text, geometry)
            model.selectedAnnotation?.let { drawSelectionHandles(it, geometry) }
            if (model.tool == ScreenshotEditorModel.Tool.CROP) {
                val visible = model.project.visible
                val topLeft = geometry.toCanvas(visible.x, visible.y)
                drawRect(
                    Color.White,
                    topLeft = topLeft,
                    size =
                        Size(
                            (visible.width * geometry.scale).toFloat(),
                            (visible.height * geometry.scale).toFloat(),
                        ),
                    style = Stroke(2.dp.toPx()),
                )
                drawHandle(topLeft)
                drawHandle(
                    Offset(topLeft.x + (visible.width * geometry.scale).toFloat(), topLeft.y)
                )
                drawHandle(
                    Offset(topLeft.x, topLeft.y + (visible.height * geometry.scale).toFloat())
                )
                drawHandle(
                    Offset(
                        topLeft.x + (visible.width * geometry.scale).toFloat(),
                        topLeft.y + (visible.height * geometry.scale).toFloat(),
                    )
                )
            }
        }
    }
}

private fun androidx.compose.ui.graphics.drawscope.DrawScope.drawSelectionHandles(
    annotation: Annotation,
    geometry: ScreenshotGeometry,
) {
    if (annotation.type == AnnotationType.ARROW) {
        drawHandle(geometry.toCanvas(annotation.x, annotation.y))
        drawHandle(
            geometry.toCanvas(annotation.x + annotation.width, annotation.y + annotation.height)
        )
        return
    }
    val box = annotation.bounds
    val right = box.x + box.width
    val bottom = box.y + box.height
    drawHandle(geometry.toCanvas(box.x, box.y))
    drawHandle(geometry.toCanvas(right, box.y))
    drawHandle(geometry.toCanvas(box.x, bottom))
    drawHandle(geometry.toCanvas(right, bottom))
}

private fun androidx.compose.ui.graphics.drawscope.DrawScope.drawHandle(centre: Offset) {
    val radius = 4.dp.toPx()
    drawCircle(Color.White, radius = radius, center = centre)
    drawCircle(
        Color(0xFF4785FF),
        radius = radius,
        center = centre,
        style = Stroke(1.5.dp.toPx()),
    )
}

@Composable
private fun EditorToolPanel(model: ScreenshotEditorModel, tool: ScreenshotEditorModel.Tool) {
    if (tool == ScreenshotEditorModel.Tool.STYLE) {
        StylePanel(model)
        return
    }
    CapPanelScaffold(
        title = stringResource(tool.label),
        onDone = model::closePanel,
        doneLabel = stringResource(R.string.screenshot_done),
    ) {
        if (usesColours(tool)) AnnotationColours(model)
        if (usesWidth(tool)) {
            CapTickSlider(
                label = stringResource(R.string.screenshot_stroke),
                value = (model.selectedAnnotation?.strokeWidth ?: model.strokeWidth).roundToInt(),
                range = 2..24,
                onValueChange = { model.stroke(it.toDouble()) },
                modifier = Modifier.padding(top = 4.dp).testTag("screenshot-width-slider"),
            )
        }
        when (tool) {
            ScreenshotEditorModel.Tool.TEXT -> TextControls(model)
            ScreenshotEditorModel.Tool.CROP -> CropControls(model)
            ScreenshotEditorModel.Tool.BLUR,
            ScreenshotEditorModel.Tool.PIXELATE ->
                Text(
                    text = stringResource(R.string.screenshot_mask_hint),
                    color = CapTheme.colors.textSecondary,
                    style = CapType.body,
                    modifier = Modifier.padding(top = 12.dp),
                )
            else -> Unit
        }
        val selected = model.selectedAnnotation
        if (selected != null && edits(tool, selected)) {
            DeleteAnnotationButton(model = model, tool = tool)
        }
    }
}

private fun usesColours(tool: ScreenshotEditorModel.Tool): Boolean =
    tool in
        setOf(
            ScreenshotEditorModel.Tool.ARROW,
            ScreenshotEditorModel.Tool.RECTANGLE,
            ScreenshotEditorModel.Tool.CIRCLE,
            ScreenshotEditorModel.Tool.TEXT,
            ScreenshotEditorModel.Tool.DRAW,
            ScreenshotEditorModel.Tool.HIGHLIGHT,
        )

private fun usesWidth(tool: ScreenshotEditorModel.Tool): Boolean =
    tool in
        setOf(
            ScreenshotEditorModel.Tool.ARROW,
            ScreenshotEditorModel.Tool.RECTANGLE,
            ScreenshotEditorModel.Tool.CIRCLE,
            ScreenshotEditorModel.Tool.TEXT,
            ScreenshotEditorModel.Tool.DRAW,
        )

private fun edits(tool: ScreenshotEditorModel.Tool, annotation: Annotation): Boolean =
    when (tool) {
        ScreenshotEditorModel.Tool.SELECT -> true
        ScreenshotEditorModel.Tool.BLUR,
        ScreenshotEditorModel.Tool.PIXELATE -> annotation.type == AnnotationType.MASK
        else -> annotation.type == tool.type
    }

@Composable
private fun AnnotationColours(model: ScreenshotEditorModel) {
    val scrollState = rememberScrollState()
    val spacing = 8.dp
    BoxWithConstraints(Modifier.fillMaxWidth()) {
        val fittedSize =
            ((maxWidth - spacing * (Screenshots.COLORS.size - 1)) /
                    Screenshots.COLORS.size.toFloat() - 4.dp)
                .value
                .toInt()
                .coerceAtMost(40)
        Row(
            modifier =
                Modifier.fillMaxWidth()
                    .horizontalScrollFade(scrollState, MaterialTheme.colorScheme.background)
                    .horizontalScroll(scrollState)
                    .padding(top = 2.dp, bottom = 18.dp),
            horizontalArrangement = Arrangement.spacedBy(spacing),
        ) {
            Screenshots.COLORS.forEachIndexed { index, rgb ->
                CapColorSwatch(
                    label = stringResource(colourName(index)),
                    selected = (model.selectedAnnotation?.strokeColor ?: model.color) == rgb,
                    onClick = { model.pick(rgb) },
                    color = Color(rgb.argb),
                    size = fittedSize,
                    borderColor =
                        if (index == Screenshots.COLORS.lastIndex) Color(0xFF606060)
                        else Color.Unspecified,
                )
            }
        }
    }
}

private fun colourName(index: Int): Int =
    when (index) {
        0 -> R.string.screenshot_colour_blue
        1 -> R.string.screenshot_colour_sky
        2 -> R.string.screenshot_colour_yellow
        3 -> R.string.screenshot_colour_orange
        4 -> R.string.screenshot_colour_green
        5 -> R.string.screenshot_colour_white
        else -> R.string.screenshot_colour_black
    }

@Composable
private fun TextControls(model: ScreenshotEditorModel) {
    val editing =
        model.editingText?.let { id ->
            model.project.annotations.firstOrNull { annotation -> annotation.id == id }
        }
    if (editing != null) {
        OutlinedTextField(
            value = editing.text.orEmpty(),
            onValueChange = model::type,
            modifier = Modifier.fillMaxWidth().padding(top = 8.dp),
            placeholder = { Text(stringResource(R.string.screenshot_text_placeholder)) },
            textStyle = CapType.body,
        )
    } else {
        Text(
            text = stringResource(R.string.screenshot_text_hint),
            color = CapTheme.colors.textSecondary,
            style = CapType.body,
            modifier = Modifier.padding(top = 12.dp),
        )
    }
}

@Composable
private fun CropControls(model: ScreenshotEditorModel) {
    Row(
        modifier = Modifier.fillMaxWidth().padding(top = 4.dp),
        horizontalArrangement = Arrangement.SpaceBetween,
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(
            text = stringResource(R.string.screenshot_crop_hint),
            color = CapTheme.colors.textSecondary,
            style = CapType.body,
            modifier = Modifier.widthIn(max = 240.dp),
        )
        PanelTextButton(
            text = stringResource(R.string.screenshot_crop_reset),
            onClick = model::resetCrop,
            tag = "screenshot-crop-reset",
        )
    }
}

@Composable
private fun DeleteAnnotationButton(model: ScreenshotEditorModel, tool: ScreenshotEditorModel.Tool) {
    PanelTextButton(
        text =
            stringResource(
                R.string.screenshot_delete_annotation,
                stringResource(tool.label).lowercase(),
            ),
        onClick = model::deleteSelected,
        tag = "screenshot-delete-annotation",
        modifier = Modifier.padding(top = 8.dp),
    )
}

@Composable
private fun PanelTextButton(
    text: String,
    onClick: () -> Unit,
    tag: String,
    modifier: Modifier = Modifier,
) {
    Box(
        modifier = modifier.height(56.dp).clickable(onClick = onClick).testTag(tag),
        contentAlignment = Alignment.CenterStart,
    ) {
        Text(text = text, color = MaterialTheme.colorScheme.onSurface, style = CapType.bodyStrong)
    }
}

private enum class StyleSource(val label: Int) {
    Wallpaper(R.string.screenshot_style_wallpaper),
    Gradient(R.string.screenshot_style_gradient),
    Colour(R.string.screenshot_style_colour),
    None(R.string.screenshot_style_none),
}

@Composable
private fun StylePanel(model: ScreenshotEditorModel) {
    val source = model.project.background.source
    var browsing by
        remember(source) {
            mutableStateOf(
                when (source) {
                    BackgroundSource.None -> StyleSource.None
                    is BackgroundSource.Wallpaper -> StyleSource.Wallpaper
                    is BackgroundSource.Gradient -> StyleSource.Gradient
                    is BackgroundSource.Color -> StyleSource.Colour
                }
            )
        }
    CapPanelScaffold(
        title = stringResource(R.string.screenshot_tool_style),
        onDone = model::closePanel,
        doneLabel = stringResource(R.string.screenshot_done),
    ) {
        FlowRow(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.spacedBy(22.dp),
        ) {
            StyleSource.entries.forEach { mode ->
                CapEditorToolItem(
                    label = stringResource(mode.label),
                    selected = browsing == mode,
                    onClick = {
                        browsing = mode
                        if (mode == StyleSource.None) {
                            model.change(
                                model.project.copy(
                                    background =
                                        model.project.background.copy(
                                            source = BackgroundSource.None
                                        )
                                )
                            )
                        }
                    },
                )
            }
        }
        when (browsing) {
            StyleSource.Wallpaper -> WallpaperSwatches(model)
            StyleSource.Gradient -> GradientSwatches(model)
            StyleSource.Colour -> ColourSwatches(model)
            StyleSource.None -> Box(Modifier.height(18.dp))
        }
        Column(verticalArrangement = Arrangement.spacedBy(14.dp)) {
            CapTickSlider(
                label = stringResource(R.string.screenshot_padding),
                value = model.project.background.padding.roundToInt(),
                range = 0..40,
                onValueChange = { value ->
                    model.change(
                        model.project.copy(
                            background = model.project.background.copy(padding = value.toDouble())
                        )
                    )
                },
            )
            CapTickSlider(
                label = stringResource(R.string.screenshot_rounding),
                value = model.project.background.rounding.roundToInt(),
                range = 0..100,
                onValueChange = { value ->
                    model.change(
                        model.project.copy(
                            background = model.project.background.copy(rounding = value.toDouble())
                        )
                    )
                },
            )
            CapTickSlider(
                label = stringResource(R.string.screenshot_shadow),
                value = model.project.background.shadow.roundToInt(),
                range = 0..100,
                onValueChange = { value ->
                    model.change(
                        model.project.copy(
                            background = model.project.background.copy(shadow = value.toDouble())
                        )
                    )
                },
            )
        }
    }
}

@Composable
private fun WallpaperSwatches(model: ScreenshotEditorModel) {
    val scrollState = rememberScrollState()
    val spacing = 8.dp
    BoxWithConstraints(Modifier.fillMaxWidth()) {
        val count = DesignWallpaper.entries.size
        val size = ((maxWidth - spacing * (count - 1)) / count.toFloat() - 4.dp).coerceAtMost(52.dp)
        Row(
            modifier =
                Modifier.fillMaxWidth()
                    .horizontalScrollFade(scrollState, MaterialTheme.colorScheme.background)
                    .horizontalScroll(scrollState)
                    .padding(top = 6.dp, bottom = 18.dp),
            horizontalArrangement = Arrangement.spacedBy(spacing),
        ) {
            DesignWallpaper.entries.forEach { wallpaper ->
                val source = BackgroundSource.Wallpaper(wallpaper.id)
                WallpaperSwatch(
                    wallpaper = wallpaper,
                    selected = model.project.background.source == source,
                    size = size,
                    onClick = {
                        model.change(
                            model.project.copy(
                                background = model.project.background.copy(source = source)
                            )
                        )
                    },
                )
            }
        }
    }
}

@Composable
private fun WallpaperSwatch(
    wallpaper: DesignWallpaper,
    selected: Boolean,
    size: Dp,
    onClick: () -> Unit,
) {
    val label =
        stringResource(
            when (wallpaper) {
                DesignWallpaper.Sky -> R.string.screenshot_wallpaper_sky
                DesignWallpaper.Dusk -> R.string.screenshot_wallpaper_dusk
                DesignWallpaper.Paper -> R.string.screenshot_wallpaper_paper
                DesignWallpaper.Ink -> R.string.screenshot_wallpaper_ink
                DesignWallpaper.Mint -> R.string.screenshot_wallpaper_mint
                DesignWallpaper.Sand -> R.string.screenshot_wallpaper_sand
            }
        )
    Box(
        modifier =
            Modifier.size(size)
                .selectable(selected = selected, onClick = onClick, role = Role.RadioButton)
                .semantics {
                    contentDescription = label
                    this.selected = selected
                },
        contentAlignment = Alignment.Center,
    ) {
        val shape = RoundedCornerShape(12.dp)
        Box(Modifier.size(size - 4.dp).clip(shape)) {
            Canvas(Modifier.fillMaxSize()) { drawDesignWallpaperSwatch(wallpaper) }
        }
        if (selected)
            Box(Modifier.size(size - 4.dp).border(2.dp, CapTheme.colors.editorText, shape))
    }
}

@Composable
private fun GradientSwatches(model: ScreenshotEditorModel) {
    val scrollState = rememberScrollState()
    Row(
        modifier =
            Modifier.fillMaxWidth()
                .horizontalScrollFade(scrollState, MaterialTheme.colorScheme.background)
                .horizontalScroll(scrollState)
                .padding(top = 6.dp, bottom = 18.dp),
        horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Studio.GRADIENT_PRESETS.forEachIndexed { index, gradient ->
            CapColorSwatch(
                label = stringResource(R.string.screenshot_gradient_name, index + 1),
                selected = model.project.background.source == gradient,
                onClick = {
                    model.change(
                        model.project.copy(
                            background = model.project.background.copy(source = gradient)
                        )
                    )
                },
                brush = gradientBrush(gradient),
                size = 48,
            )
        }
    }
}

@Composable
private fun ColourSwatches(model: ScreenshotEditorModel) {
    val scrollState = rememberScrollState()
    val spacing = 8.dp
    BoxWithConstraints(Modifier.fillMaxWidth()) {
        val fittedSize =
            ((maxWidth - spacing * (Studio.COLORS.size - 1)) / Studio.COLORS.size.toFloat() - 4.dp)
                .value
                .toInt()
                .coerceIn(MIN_COLOUR_SWATCH, 48)
        Row(
            modifier =
                Modifier.fillMaxWidth()
                    .horizontalScrollFade(scrollState, MaterialTheme.colorScheme.background)
                    .horizontalScroll(scrollState)
                    .padding(top = 6.dp, bottom = 18.dp),
            horizontalArrangement = Arrangement.spacedBy(spacing),
        ) {
            Studio.COLORS.forEachIndexed { index, rgb ->
                val source = BackgroundSource.Color(rgb)
                CapColorSwatch(
                    label = stringResource(R.string.screenshot_colour_name, index + 1),
                    selected = model.project.background.source == source,
                    onClick = {
                        model.change(
                            model.project.copy(
                                background = model.project.background.copy(source = source)
                            )
                        )
                    },
                    color = Color(rgb.argb),
                    size = fittedSize,
                )
            }
        }
    }
}

private const val MIN_COLOUR_SWATCH = 44
