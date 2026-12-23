package so.cap.mobile.features.screenshot

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.ScrollState
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.detectDragGestures
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.requiredSize
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.imageResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import kotlin.math.roundToInt
import so.cap.kit.Annotation
import so.cap.kit.AnnotationPoint
import so.cap.kit.AnnotationType
import so.cap.kit.AspectRatio
import so.cap.kit.BackgroundSource
import so.cap.kit.ScreenshotRect
import so.cap.kit.Screenshots
import so.cap.kit.Studio
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapColorSwatch
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapPanelScaffold
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.features.studio.CompactEditorTools
import so.cap.mobile.features.studio.DesignWallpaper
import so.cap.mobile.features.studio.EditorAction
import so.cap.mobile.features.studio.EditorHeader
import so.cap.mobile.features.studio.EditorTool
import so.cap.mobile.features.studio.EditorTools
import so.cap.mobile.features.studio.EditorTray
import so.cap.mobile.features.studio.EditorWorkspace
import so.cap.mobile.features.studio.LocalStatusBarPreview
import so.cap.mobile.features.studio.PanelTextChoices
import so.cap.mobile.features.studio.PanelTickSlider
import so.cap.mobile.features.studio.Wallpaper
import so.cap.mobile.features.studio.drawDesignWallpaperSwatch
import so.cap.mobile.features.studio.gradientBrush
import so.cap.mobile.features.studio.withCleanStatusBar

private val ROOT_TOOLS =
    listOf(
        ScreenshotEditorModel.Tool.ARROW,
        ScreenshotEditorModel.Tool.RECTANGLE,
        ScreenshotEditorModel.Tool.CIRCLE,
        ScreenshotEditorModel.Tool.TEXT,
        ScreenshotEditorModel.Tool.DRAW,
        ScreenshotEditorModel.Tool.BLUR,
        ScreenshotEditorModel.Tool.PIXELATE,
        ScreenshotEditorModel.Tool.HIGHLIGHT,
        ScreenshotEditorModel.Tool.CROP,
        ScreenshotEditorModel.Tool.STYLE,
    )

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
    val back: () -> Unit = {
        when {
            sharePanel != null -> onKeepEditing()
            model.panel != null -> model.closePanel()
            else -> onClose()
        }
    }
    BackHandler(onBack = back)
    val tray =
        when {
            sharePanel != null -> EditorTray.OUTPUT
            model.panel != null -> EditorTray.PANEL
            else -> EditorTray.TOOLS
        }
    EditorWorkspace(
        tray = tray,
        video = false,
        tag = "screenshot-editor",
        modifier = modifier,
        header = {
            EditorHeader(
                title = stringResource(R.string.screenshot_title),
                closeLabel = stringResource(R.string.screenshot_close),
                onClose = back,
                canUndo = model.canUndo,
                canRedo = model.canRedo,
                onUndo = model::undo,
                onRedo = model::redo,
                actionLabel = stringResource(R.string.screenshot_done),
                actionTag = "screenshot-done",
                onAction =
                    if (sharePanel != null) null
                    else {
                        {
                            model.finishText()
                            onDone()
                        }
                    },
            )
        },
        media = {
            Box(Modifier.fillMaxSize().padding(16.dp)) {
                ScreenshotCanvas(
                    model = model,
                    images = images,
                    gesturesEnabled = sharePanel == null,
                )
            }
        },
        tools = {
            val panel = model.panel
            if (panel == null && sharePanel == null) {
                val tools = ROOT_TOOLS.map { tool ->
                    EditorTool(
                        label = stringResource(tool.label),
                        icon = tool.icon,
                        tag = "screenshot-tool-${tool.name.lowercase()}",
                        active = model.tool == tool && tool != ScreenshotEditorModel.Tool.STYLE,
                    ) {
                        model.choose(tool)
                    }
                }
                BoxWithConstraints(Modifier.fillMaxWidth()) {
                    if (maxWidth < 350.dp || LocalDensity.current.fontScale > 1.3f) {
                        CompactEditorTools(tools.take(7), tools.drop(7), 4, "screenshot")
                    } else {
                        EditorTools(
                            tools,
                            maximumColumns = 5,
                            height = 74.dp,
                            modifier = Modifier.testTag("screenshot-tool-row"),
                        )
                    }
                }
            } else {
                key(tray, panel) {
                    Box(
                        Modifier.fillMaxSize()
                            .verticalScroll(rememberScrollState())
                            .padding(horizontal = 24.dp, vertical = 12.dp)
                            .testTag("screenshot-panel")
                    ) {
                        if (sharePanel != null) {
                            CapPanelScaffold(
                                stringResource(R.string.screenshot_title),
                                onKeepEditing,
                                doneLabel = stringResource(R.string.screenshot_close),
                            ) {
                                sharePanel()
                            }
                        } else if (panel != null) EditorToolPanel(model, panel)
                    }
                }
            }
        },
    )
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
private fun ScreenshotCanvas(
    model: ScreenshotEditorModel,
    images: ScreenshotImages,
    gesturesEnabled: Boolean,
) {
    val text = rememberTextMeasurer()
    val shown = model.shown
    val project =
        if (LocalStatusBarPreview.current.value)
            shown.copy(background = shown.background.withCleanStatusBar())
        else shown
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
                        detectTapGestures {
                            if (
                                model.tool == ScreenshotEditorModel.Tool.TEXT && model.panel == null
                            )
                                model.choose(model.tool)
                            model.tap(image(it), slop)
                        }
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
            if (gesturesEnabled)
                model.selectedAnnotation?.let { drawSelectionHandles(it, geometry) }
            if (gesturesEnabled && model.tool == ScreenshotEditorModel.Tool.CROP) {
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
    drawRect(
        Color.White.copy(alpha = 0.85f),
        topLeft = geometry.toCanvas(box.x, box.y),
        size =
            Size((box.width * geometry.scale).toFloat(), (box.height * geometry.scale).toFloat()),
        style = Stroke(1.dp.toPx()),
    )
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
            PanelTickSlider(
                label =
                    stringResource(
                        if (tool == ScreenshotEditorModel.Tool.TEXT) R.string.screenshot_text_size
                        else R.string.screenshot_stroke
                    ),
                value = model.selectedAnnotation?.strokeWidth ?: model.strokeWidth,
                range = 2f..24f,
                onAdjust = { model.stroke(it.roundToInt().toDouble()) },
                onFinished = {},
                modifier = Modifier.testTag("screenshot-width-slider"),
            )
        }
        when (tool) {
            ScreenshotEditorModel.Tool.TEXT -> TextControls(model)
            ScreenshotEditorModel.Tool.CROP -> CropControls(model)
            ScreenshotEditorModel.Tool.BLUR,
            ScreenshotEditorModel.Tool.PIXELATE ->
                Text(
                    text = stringResource(R.string.screenshot_mask_hint),
                    color = CapTheme.colors.onCanvasSecondary,
                    style = CapType.bodyText,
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
    BoxWithConstraints(Modifier.fillMaxWidth()) {
        val spacing =
            ((maxWidth - 48.dp * Screenshots.COLORS.size) / (Screenshots.COLORS.size - 1)).coerceIn(
                0.dp,
                8.dp,
            )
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
        val focus = remember { FocusRequester() }
        LaunchedEffect(editing.id) { focus.requestFocus() }
        OutlinedTextField(
            value = editing.text.orEmpty(),
            onValueChange = model::type,
            modifier = Modifier.fillMaxWidth().padding(top = 8.dp).focusRequester(focus),
            placeholder = { Text(stringResource(R.string.screenshot_text_placeholder)) },
            textStyle = CapType.bodyText,
        )
    } else {
        Text(
            text = stringResource(R.string.screenshot_text_hint),
            color = CapTheme.colors.onCanvasSecondary,
            style = CapType.bodyText,
            modifier = Modifier.padding(top = 12.dp),
        )
    }
}

@Composable
private fun CropControls(model: ScreenshotEditorModel) {
    val project = model.project
    val visible = project.visible
    Text(
        stringResource(
            R.string.screenshot_dimensions,
            visible.width.roundToInt(),
            visible.height.roundToInt(),
        ),
        color = Color.White,
        style = CapType.control,
        modifier = Modifier.padding(vertical = 8.dp),
    )
    Text(
        stringResource(R.string.screenshot_crop_hint),
        color = CapTheme.colors.onCanvasSecondary,
        style = CapType.secondary,
    )
    FlowRow(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        listOf(
                AspectRatio.SQUARE to R.string.aspect_square,
                AspectRatio.VERTICAL to R.string.aspect_vertical,
                AspectRatio.WIDE to R.string.aspect_wide,
            )
            .forEach { (aspect, label) ->
                val ratio = checkNotNull(aspect.ratio)
                val width = minOf(visible.width, visible.height * ratio)
                val height = width / ratio
                EditorAction(
                    label = stringResource(label),
                    onClick = {
                        val crop =
                            ScreenshotRect(
                                visible.x + (visible.width - width) / 2,
                                visible.y + (visible.height - height) / 2,
                                width,
                                height,
                            )
                        model.change(project.cropping(crop))
                    },
                    enabled = minOf(width, height) >= Screenshots.MIN_CROP,
                    background = CapTheme.colors.selectedTray,
                )
            }
    }
    EditorAction(
        stringResource(R.string.screenshot_crop_reset),
        model::resetCrop,
        Modifier.fillMaxWidth().testTag("screenshot-crop-reset"),
        enabled = project.crop != null,
        foreground = CapTheme.colors.link,
    )
}

@Composable
private fun DeleteAnnotationButton(model: ScreenshotEditorModel, tool: ScreenshotEditorModel.Tool) {
    EditorAction(
        label =
            stringResource(
                R.string.screenshot_delete_annotation,
                stringResource(tool.label).lowercase(),
            ),
        onClick = model::deleteSelected,
        modifier = Modifier.fillMaxWidth().testTag("screenshot-delete-annotation"),
        icon = CapIcons.Delete,
        foreground = Color(0xFFFFCDD7),
    )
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
    ScreenshotStyleOptions(model) {
        PanelTextChoices(
            options = StyleSource.entries.map { it to stringResource(it.label) },
            selected = browsing,
            onSelect = { mode ->
                browsing = mode
                if (mode == StyleSource.None) {
                    model.change(
                        model.project.copy(
                            background =
                                model.project.background.copy(source = BackgroundSource.None)
                        )
                    )
                }
            },
            tag = "screenshot-background-source",
        )
        when (browsing) {
            StyleSource.Wallpaper -> WallpaperSwatches(model)
            StyleSource.Gradient -> GradientSwatches(model)
            StyleSource.Colour -> ColourSwatches(model)
            StyleSource.None -> Unit
        }
        if (browsing != StyleSource.None) {
            val project = model.project
            val background = project.background
            PanelTickSlider(
                label = stringResource(R.string.screenshot_padding),
                value = background.padding,
                range = 0f..40f,
                onAdjust = {
                    model.adjust(
                        project.copy(
                            background = background.copy(padding = it.roundToInt().toDouble())
                        )
                    )
                },
                onFinished = model::finishAdjusting,
            )
            PanelTickSlider(
                label = stringResource(R.string.screenshot_rounding),
                value = background.rounding,
                range = 0f..100f,
                onAdjust = {
                    model.adjust(
                        project.copy(
                            background = background.copy(rounding = it.roundToInt().toDouble())
                        )
                    )
                },
                onFinished = model::finishAdjusting,
            )
            PanelTickSlider(
                label = stringResource(R.string.screenshot_shadow),
                value = background.shadow,
                range = 0f..100f,
                onAdjust = {
                    model.adjust(
                        project.copy(
                            background = background.copy(shadow = it.roundToInt().toDouble())
                        )
                    )
                },
                onFinished = model::finishAdjusting,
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
        if (selected) Box(Modifier.size(size - 4.dp).border(2.dp, CapTheme.colors.onCanvas, shape))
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
