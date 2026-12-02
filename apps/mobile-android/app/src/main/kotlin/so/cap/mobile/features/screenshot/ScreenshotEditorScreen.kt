package so.cap.mobile.features.screenshot

import androidx.activity.compose.BackHandler
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectDragGestures
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.requiredSize
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.IconButtonDefaults
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.OutlinedTextFieldDefaults
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.scale
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.PathEffect
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.imageResource
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.unit.dp
import so.cap.kit.AnnotationPoint
import so.cap.kit.BackgroundSource
import so.cap.kit.Screenshots
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.features.studio.BackgroundPanel
import so.cap.mobile.features.studio.LabeledSlider
import so.cap.mobile.features.studio.Wallpaper

private val Rail = Color(0xFF101012)
private val Glass = Color.White.copy(alpha = 0.12f)

@Composable
fun ScreenshotEditorScreen(
    model: ScreenshotEditorModel,
    images: ScreenshotImages,
    onClose: () -> Unit,
    onDone: () -> Unit,
) {
    BackHandler(onBack = onClose)
    CapTheme(darkTheme = true) {
        Column(
            Modifier.fillMaxSize()
                .background(Color.Black)
                .windowInsetsPadding(WindowInsets.safeDrawing)
                .imePadding()
                .testTag("screenshot-editor")
        ) {
            TopBar(model, onClose, onDone)
            ScreenshotCanvas(
                model,
                images,
                Modifier.weight(1f).fillMaxWidth().padding(horizontal = 16.dp, vertical = 10.dp),
            )
            AnimatedContent(
                targetState = model.tool == ScreenshotEditorModel.Tool.STYLE,
                transitionSpec = { fadeIn() togetherWith fadeOut() },
                label = "screenshot-context",
            ) { styling ->
                if (styling) {
                    BackgroundPanel(
                        background = model.project.background,
                        onChange = { model.change(model.project.copy(background = it)) },
                        onAdjust = { model.adjust(model.project.copy(background = it)) },
                        onAdjusted = model::finishAdjusting,
                        modifier =
                            Modifier.fillMaxWidth()
                                .height(300.dp)
                                .verticalScroll(rememberScrollState()),
                        aspectRatio = model.project.aspectRatio,
                        onAspectRatio = { model.change(model.project.copy(aspectRatio = it)) },
                        statusBarKnown = model.project.insets != null,
                    )
                } else {
                    ContextStrip(model)
                }
            }
            ToolRail(model)
        }
    }
}

@Composable
private fun TopBar(model: ScreenshotEditorModel, onClose: () -> Unit, onDone: () -> Unit) {
    Row(
        Modifier.fillMaxWidth().padding(start = 8.dp, end = 16.dp, top = 4.dp, bottom = 4.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        BarIcon(R.drawable.ic_close, R.string.screenshot_close, true, onClose)
        Text(
            stringResource(R.string.screenshot_title),
            Modifier.weight(1f).padding(start = 4.dp),
            style = MaterialTheme.typography.titleMedium,
            color = Color.White,
        )
        BarIcon(R.drawable.ic_undo, R.string.studio_undo, model.canUndo, model::undo)
        BarIcon(R.drawable.ic_redo, R.string.studio_redo, model.canRedo, model::redo)
        Button(
            onClick = {
                model.finishText()
                onDone()
            },
            modifier = Modifier.padding(start = 6.dp).testTag("screenshot-done"),
            colors =
                ButtonDefaults.buttonColors(
                    containerColor = CapTheme.colors.blue,
                    contentColor = Color.White,
                ),
        ) {
            Text(stringResource(R.string.screenshot_done), fontWeight = FontWeight.SemiBold)
        }
    }
}

@Composable
private fun BarIcon(icon: Int, label: Int, enabled: Boolean, onClick: () -> Unit) {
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
private fun ScreenshotCanvas(
    model: ScreenshotEditorModel,
    images: ScreenshotImages,
    modifier: Modifier,
) {
    val text = rememberTextMeasurer()
    val project = model.shown
    val wallpaper =
        (project.background.source as? BackgroundSource.Wallpaper)?.let { source ->
            Wallpaper.of(source.id)?.let { ImageBitmap.imageResource(it.image) }
        }
    BoxWithConstraints(modifier, contentAlignment = Alignment.Center) {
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
        Canvas(
            Modifier.requiredSize(
                    with(density) { output.width.toFloat().toDp() },
                    with(density) { output.height.toFloat().toDp() },
                )
                .clip(RoundedCornerShape(10.dp))
                .testTag("screenshot-canvas")
                .pointerInput(model.tool, geometry.display) {
                    detectTapGestures { model.tap(image(it), slop) }
                }
                .pointerInput(model.tool, geometry.display) {
                    detectDragGestures(
                        onDragStart = { model.press(image(it), slop) },
                        onDragEnd = model::release,
                        onDragCancel = model::release,
                    ) { change, _ ->
                        change.consume()
                        model.drag(image(change.position))
                    }
                }
        ) {
            drawScreenshot(project, images, wallpaper, text, geometry)
            val chosen = model.selectedAnnotation
            if (chosen != null) {
                val box = chosen.bounds
                val pad = 6.dp.toPx()
                val topLeft = geometry.toCanvas(box.x, box.y)
                drawRoundRect(
                    Color.White,
                    topLeft = Offset(topLeft.x - pad, topLeft.y - pad),
                    size =
                        Size(
                            (box.width * geometry.scale).toFloat() + 2 * pad,
                            (box.height * geometry.scale).toFloat() + 2 * pad,
                        ),
                    cornerRadius = CornerRadius(6.dp.toPx()),
                    style =
                        Stroke(
                            1.5.dp.toPx(),
                            pathEffect = PathEffect.dashPathEffect(floatArrayOf(8f, 6f)),
                        ),
                )
            }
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
            }
        }
    }
}

@Composable
private fun ContextStrip(model: ScreenshotEditorModel) {
    Column(
        Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 10.dp),
        verticalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        val editing = model.editingText
        if (editing != null) {
            val current = model.project.annotations.firstOrNull { it.id == editing }?.text.orEmpty()
            Row(verticalAlignment = Alignment.CenterVertically) {
                OutlinedTextField(
                    value = current,
                    onValueChange = model::type,
                    modifier = Modifier.weight(1f).testTag("screenshot-text"),
                    placeholder = { Text(stringResource(R.string.screenshot_text_placeholder)) },
                    singleLine = true,
                    colors =
                        OutlinedTextFieldDefaults.colors(
                            focusedTextColor = Color.White,
                            unfocusedTextColor = Color.White,
                            focusedBorderColor = Color.White,
                        ),
                )
                TextButton(onClick = model::finishText) {
                    Text(stringResource(R.string.screenshot_done))
                }
            }
            return@Column
        }
        when (model.tool) {
            ScreenshotEditorModel.Tool.CROP ->
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Hint(R.string.screenshot_crop_hint, Modifier.weight(1f))
                    TextButton(onClick = model::resetCrop, enabled = model.project.crop != null) {
                        Text(stringResource(R.string.screenshot_crop_reset))
                    }
                }
            ScreenshotEditorModel.Tool.BLUR,
            ScreenshotEditorModel.Tool.PIXELATE -> Hint(R.string.screenshot_mask_hint)
            else -> {
                Palette(model)
                if (model.tool != ScreenshotEditorModel.Tool.HIGHLIGHT) {
                    LabeledSlider(
                        R.string.screenshot_stroke,
                        model.strokeWidth,
                        2f..24f,
                        onFinished = {},
                    ) {
                        model.stroke(it)
                    }
                }
                if (model.selected != null) {
                    TextButton(onClick = model::deleteSelected) {
                        Icon(
                            painterResource(R.drawable.ic_delete),
                            contentDescription = null,
                            Modifier.size(18.dp),
                        )
                        Spacer(Modifier.width(6.dp))
                        Text(stringResource(R.string.screenshot_delete))
                    }
                }
            }
        }
    }
}

@Composable
private fun Hint(label: Int, modifier: Modifier = Modifier) {
    Text(
        stringResource(label),
        modifier.padding(vertical = 8.dp),
        style = MaterialTheme.typography.bodySmall,
        color = Color.White.copy(alpha = 0.6f),
    )
}

@Composable
private fun Palette(model: ScreenshotEditorModel) {
    val haptics = LocalHapticFeedback.current
    Row(
        Modifier.fillMaxWidth().horizontalScroll(rememberScrollState()),
        horizontalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        Screenshots.COLORS.forEachIndexed { index, color ->
            val chosen = color == model.color
            val scale by animateFloatAsState(if (chosen) 1.15f else 1f, label = "colour")
            val label =
                stringResource(R.string.screenshot_colour, index + 1, Screenshots.COLORS.size)
            Box(
                Modifier.size(30.dp)
                    .scale(scale)
                    .border(
                        2.dp,
                        if (chosen) Color.White else Color.White.copy(alpha = 0.2f),
                        CircleShape,
                    )
                    .padding(4.dp)
                    .clip(CircleShape)
                    .background(Color(color.argb))
                    .clickable(role = Role.RadioButton) {
                        haptics.performHapticFeedback(HapticFeedbackType.SegmentTick)
                        model.pick(color)
                    }
                    .semantics {
                        contentDescription = label
                        selected = chosen
                    }
            )
        }
    }
}

@Composable
private fun ToolRail(model: ScreenshotEditorModel) {
    val haptics = LocalHapticFeedback.current
    Row(
        Modifier.fillMaxWidth()
            .background(Rail)
            .horizontalScroll(rememberScrollState())
            .padding(horizontal = 10.dp, vertical = 10.dp),
        horizontalArrangement = Arrangement.spacedBy(4.dp),
    ) {
        ScreenshotEditorModel.Tool.entries.forEach { tool ->
            val chosen = tool == model.tool
            val fill by
                animateColorAsState(if (chosen) Color.White else Color.Transparent, label = "tool")
            val ink by
                animateColorAsState(if (chosen) Color.Black else Color.White, label = "tool-ink")
            val label = stringResource(tool.label)
            Column(
                Modifier.width(60.dp)
                    .clip(RoundedCornerShape(16.dp))
                    .clickable(role = Role.Tab) {
                        if (!chosen) haptics.performHapticFeedback(HapticFeedbackType.SegmentTick)
                        model.choose(tool)
                    }
                    .padding(vertical = 4.dp)
                    .semantics(mergeDescendants = true) { selected = chosen }
                    .testTag("screenshot-tool-" + tool.name.lowercase()),
                horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.spacedBy(4.dp),
            ) {
                Box(
                    Modifier.size(width = 48.dp, height = 32.dp).clip(CircleShape).background(fill),
                    contentAlignment = Alignment.Center,
                ) {
                    Icon(
                        painterResource(tool.icon),
                        contentDescription = null,
                        Modifier.size(20.dp),
                        tint = ink,
                    )
                }
                Text(
                    label,
                    style = MaterialTheme.typography.labelSmall,
                    color = Color.White.copy(alpha = if (chosen) 1f else 0.7f),
                    maxLines = 1,
                )
            }
        }
    }
}

@Composable
fun GlassAction(icon: Int, label: Int, onClick: () -> Unit, modifier: Modifier = Modifier) {
    Column(
        modifier
            .clip(RoundedCornerShape(18.dp))
            .background(Glass)
            .clickable(role = Role.Button, onClick = onClick)
            .padding(vertical = 14.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        Icon(
            painterResource(icon),
            contentDescription = null,
            Modifier.size(22.dp),
            tint = Color.White,
        )
        Text(
            stringResource(label),
            style = MaterialTheme.typography.labelMedium,
            color = Color.White,
        )
    }
}
