package so.cap.mobile.features.studio

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.gestures.detectDragGestures
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.requiredSize
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.draw.dropShadow
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.RoundRect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.ClipOp
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.PathEffect
import androidx.compose.ui.graphics.TransformOrigin
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.clipPath
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.shadow.Shadow
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.imageResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.CustomAccessibilityAction
import androidx.compose.ui.semantics.customActions
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.DpOffset
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import kotlin.math.roundToInt
import so.cap.kit.BackgroundConfiguration
import so.cap.kit.BackgroundSource
import so.cap.kit.CameraPosition
import so.cap.kit.CameraXPosition
import so.cap.kit.CameraYPosition
import so.cap.kit.DeviceFrames
import so.cap.kit.DeviceGeometry
import so.cap.kit.InsetSpan
import so.cap.kit.StatusBars
import so.cap.kit.StudioFrame
import so.cap.kit.StudioLayout
import so.cap.kit.StudioProject
import so.cap.kit.StudioRect
import so.cap.kit.StudioSize
import so.cap.kit.StudioZoom
import so.cap.kit.ZoomSegment
import so.cap.mobile.R

internal fun fitStudioPreview(base: StudioSize, bounds: Size): StudioSize {
    val fit = minOf(bounds.width / base.width, bounds.height / base.height)
    return StudioSize(base.width * fit, base.height * fit)
}

@Composable
fun StudioStage(
    project: StudioProject,
    zoom: StudioZoom,
    modifier: Modifier = Modifier,
    focus: ZoomSegment? = null,
    onTapScreen: ((Double, Double) -> Unit)? = null,
    onDragScreen: ((Double, Double) -> Unit)? = null,
    onDragFinished: (() -> Unit)? = null,
    onMoveCamera: ((CameraPosition) -> Unit)? = null,
    highlightCamera: Boolean = false,
    camera: (@Composable (Modifier) -> Unit)? = null,
    overlay: (@Composable (Modifier) -> Unit)? = null,
    insets: InsetSpan? = null,
    stage: (@Composable (StudioFrame, () -> StudioZoom) -> Unit)? = null,
    screen: @Composable (Modifier) -> Unit,
) {
    val base = StudioLayout.baseSize(project)
    val text = rememberTextMeasurer()
    BoxWithConstraints(modifier, contentAlignment = Alignment.Center) {
        val density = LocalDensity.current
        val bounds = with(density) { Size(maxWidth.toPx(), maxHeight.toPx()) }
        val output = fitStudioPreview(base, bounds)
        val frame = StudioLayout.frame(project, output, zoom)
        val sizeDp =
            with(density) { IntSize(output.width.roundToInt(), output.height.roundToInt()) }
        Box(
            Modifier.requiredSize(
                    with(density) { sizeDp.width.toDp() },
                    with(density) { sizeDp.height.toDp() },
                )
                .clipToBounds()
                .testTag("studio-output")
        ) {
            val left = zoom.left(output, frame.display).toFloat()
            val top = zoom.top(output, frame.display).toFloat()
            Box(
                Modifier.fillMaxSize()
                    .graphicsLayer {
                        transformOrigin = TransformOrigin(0f, 0f)
                        scaleX = zoom.scale.toFloat()
                        scaleY = zoom.scale.toFloat()
                        translationX = -left * size.width * scaleX
                        translationY = -top * size.height * scaleY
                    }
                    .then(
                        if (onTapScreen == null) Modifier
                        else
                            Modifier.pointerInput(project.recording.screen, frame.display, zoom) {
                                    detectTapGestures { point ->
                                        val x = (point.x - frame.display.x) / frame.display.width
                                        val y = (point.y - frame.display.y) / frame.display.height
                                        onTapScreen(x.coerceIn(0.0, 1.0), y.coerceIn(0.0, 1.0))
                                    }
                                }
                                .pointerInput(project.recording.screen, frame.display, zoom) {
                                    detectDragGestures(
                                        onDragEnd = { onDragFinished?.invoke() },
                                        onDragCancel = { onDragFinished?.invoke() },
                                    ) { change, _ ->
                                        change.consume()
                                        val point = change.position
                                        val x = (point.x - frame.display.x) / frame.display.width
                                        val y = (point.y - frame.display.y) / frame.display.height
                                        (onDragScreen ?: onTapScreen)(
                                            x.coerceIn(0.0, 1.0),
                                            y.coerceIn(0.0, 1.0),
                                        )
                                    }
                                }
                    )
            ) {
                StudioBackground(project.background, Modifier.fillMaxSize())
                val style = project.background.device
                val device = frame.device
                val track = project.recording.screen
                val scale = frame.display.width / track.width
                val statusBar = insets?.let { StatusBars.geometry(it.insets, track) }
                if (device != null) DeviceBody(device, frame, project.background)
                Card(frame, project.background, screen) {
                    if (style.cleanStatusBar && statusBar != null) {
                        drawStatusBar(
                            StatusBars.layout(statusBar.placed(scale, 0.0, 0.0)),
                            insets.barColor,
                            text,
                        )
                    }
                }
                if (style.line) {
                    Canvas(Modifier.fillMaxSize()) {
                        val stroke = (size.width * 3f / 412f).coerceAtLeast(1f)
                        drawRoundRect(
                            Color(0xFF1B1B1B),
                            topLeft = Offset(frame.display.x.toFloat(), frame.display.y.toFloat()),
                            size =
                                Size(
                                    frame.display.width.toFloat(),
                                    frame.display.height.toFloat(),
                                ),
                            cornerRadius = CornerRadius(frame.displayRadius.toFloat()),
                            style = Stroke(stroke),
                        )
                    }
                }
                if (device != null && style.punchHole) {
                    val hole =
                        DeviceFrames.punchHole(
                            frame.display,
                            statusBar?.placed(scale, frame.display.x, frame.display.y),
                        )
                    Canvas(Modifier.fillMaxSize()) { drawPunchHole(hole) }
                }
                if (focus != null) ZoomWindow(output, frame.display, focus)
                stage?.invoke(frame) { zoom }
            }
            val cameraRect = frame.camera
            if (camera != null && cameraRect != null) {
                CameraBubble(project, frame, cameraRect, onMoveCamera, highlightCamera, camera)
            }
            overlay?.invoke(Modifier.fillMaxSize())
        }
    }
}

@Composable
private fun DeviceBody(
    device: DeviceGeometry,
    frame: StudioFrame,
    background: BackgroundConfiguration,
) {
    val density = LocalDensity.current
    val body = device.body
    val shape = RoundedCornerShape(with(density) { device.bodyRadius.toFloat().toDp() })
    if (background.shadow > 0) {
        Box(
            Modifier.offset { IntOffset(body.x.roundToInt(), body.y.roundToInt()) }
                .size(
                    with(density) { body.width.toFloat().toDp() },
                    with(density) { body.height.toFloat().toDp() },
                )
                .dropShadow(shape, shadowOf(frame, density))
        )
    }
    Canvas(Modifier.fillMaxSize()) { drawDeviceBody(device, background.device.finish) }
}

private fun shadowOf(frame: StudioFrame, density: Density): Shadow =
    with(density) {
        Shadow(
            radius = frame.shadow.blur.toFloat().toDp(),
            color = Color.Black,
            offset = DpOffset(0.dp, frame.shadow.offsetY.toFloat().toDp()),
            alpha = frame.shadow.opacity.toFloat(),
        )
    }

@Composable
private fun Card(
    frame: StudioFrame,
    background: BackgroundConfiguration,
    screen: @Composable (Modifier) -> Unit,
    overlay: DrawScope.() -> Unit,
) {
    val density = LocalDensity.current
    val display = frame.display
    val shape = RoundedCornerShape(with(density) { frame.displayRadius.toFloat().toDp() })
    Box(
        Modifier.offset { IntOffset(display.x.roundToInt(), display.y.roundToInt()) }
            .size(
                with(density) { display.width.toFloat().toDp() },
                with(density) { display.height.toFloat().toDp() },
            )
            .then(
                if (background.shadow <= 0 || frame.device != null) Modifier
                else Modifier.dropShadow(shape, shadowOf(frame, density))
            )
            .clip(shape)
    ) {
        screen(Modifier.fillMaxSize())
        Canvas(Modifier.fillMaxSize(), onDraw = overlay)
    }
}

@Composable
private fun CameraBubble(
    project: StudioProject,
    frame: StudioFrame,
    rect: StudioRect,
    onMove: ((CameraPosition) -> Unit)?,
    highlighted: Boolean,
    content: @Composable (Modifier) -> Unit,
) {
    val density = LocalDensity.current
    val haptics = LocalHapticFeedback.current
    var drag by remember { mutableStateOf(Offset.Zero) }
    val shape = RoundedCornerShape(with(density) { frame.cameraRadius.toFloat().toDp() })
    val positionActions =
        if (onMove == null) emptyList()
        else
            listOf(
                    CameraPosition(CameraXPosition.LEFT, CameraYPosition.TOP) to
                        stringResource(R.string.camera_move_top_left),
                    CameraPosition(CameraXPosition.CENTER, CameraYPosition.TOP) to
                        stringResource(R.string.camera_move_top_centre),
                    CameraPosition(CameraXPosition.RIGHT, CameraYPosition.TOP) to
                        stringResource(R.string.camera_move_top_right),
                    CameraPosition(CameraXPosition.LEFT, CameraYPosition.BOTTOM) to
                        stringResource(R.string.camera_move_bottom_left),
                    CameraPosition(CameraXPosition.CENTER, CameraYPosition.BOTTOM) to
                        stringResource(R.string.camera_move_bottom_centre),
                    CameraPosition(CameraXPosition.RIGHT, CameraYPosition.BOTTOM) to
                        stringResource(R.string.camera_move_bottom_right),
                )
                .map { (position, label) ->
                    CustomAccessibilityAction(label) {
                        if (position != project.camera.position) onMove(position)
                        true
                    }
                }
    Box(
        Modifier.offset {
                IntOffset((rect.x + drag.x).roundToInt(), (rect.y + drag.y).roundToInt())
            }
            .size(
                with(density) { rect.width.toFloat().toDp() },
                with(density) { rect.height.toFloat().toDp() },
            )
            .dropShadow(
                shape,
                Shadow(
                    radius = 14.dp,
                    color = Color.Black,
                    offset = DpOffset(0.dp, 4.dp),
                    alpha = 0.35f,
                ),
            )
            .clip(shape)
            .semantics { customActions = positionActions }
            .then(
                if (onMove == null) Modifier
                else
                    Modifier.pointerInput(frame.output, rect) {
                        detectDragGestures(
                            onDragStart = {
                                haptics.performHapticFeedback(
                                    HapticFeedbackType.GestureThresholdActivate
                                )
                            },
                            onDragEnd = {
                                val centreX =
                                    (rect.x + rect.width / 2 + drag.x) / frame.output.width
                                val centreY =
                                    (rect.y + rect.height / 2 + drag.y) / frame.output.height
                                drag = Offset.Zero
                                val next = nearestAnchor(centreX, centreY)
                                if (next != project.camera.position) {
                                    haptics.performHapticFeedback(HapticFeedbackType.SegmentTick)
                                }
                                onMove(next)
                            },
                            onDragCancel = { drag = Offset.Zero },
                        ) { change, amount ->
                            change.consume()
                            drag += amount
                        }
                    }
            )
            .graphicsLayer { if (project.camera.mirror) scaleX = -1f }
            .drawWithContent {
                drawContent()
                if (highlighted) {
                    drawRoundRect(
                        Color.White,
                        size = size,
                        cornerRadius = CornerRadius(frame.cameraRadius.toFloat()),
                        style =
                            Stroke(
                                width = 1.5.dp.toPx(),
                                pathEffect =
                                    PathEffect.dashPathEffect(
                                        floatArrayOf(5.dp.toPx(), 4.dp.toPx())
                                    ),
                            ),
                    )
                }
            }
    ) {
        content(Modifier.fillMaxSize())
    }
}

fun nearestAnchor(x: Double, y: Double): CameraPosition =
    CameraPosition(
        when {
            x < 1.0 / 3 -> CameraXPosition.LEFT
            x > 2.0 / 3 -> CameraXPosition.RIGHT
            else -> CameraXPosition.CENTER
        },
        if (y < 0.5) CameraYPosition.TOP else CameraYPosition.BOTTOM,
    )

@Composable
private fun ZoomWindow(output: StudioSize, display: StudioRect, zoom: ZoomSegment) {
    val window = StudioZoom(zoom.amount, zoom.x, zoom.y, 1.0)
    Canvas(Modifier.fillMaxSize()) {
        val left = (window.left(output, display) * size.width).toFloat()
        val top = (window.top(output, display) * size.height).toFloat()
        val area = Size(size.width / zoom.amount.toFloat(), size.height / zoom.amount.toFloat())
        val corner = CornerRadius(10.dp.toPx())
        val hole =
            Path().apply {
                addRoundRect(RoundRect(Rect(Offset(left, top), area), corner))
            }
        clipPath(hole, ClipOp.Difference) { drawRect(Color.Black.copy(alpha = 0.45f)) }
        drawRoundRect(
            Color.White,
            topLeft = Offset(left, top),
            size = area,
            cornerRadius = corner,
            style = Stroke(2.dp.toPx()),
        )
        val centre =
            Offset(
                (display.x + zoom.x * display.width).toFloat(),
                (display.y + zoom.y * display.height).toFloat(),
            )
        drawCircle(Color.White, radius = 9.dp.toPx(), center = centre, style = Stroke(2.dp.toPx()))
        drawCircle(Color.White, radius = 2.5.dp.toPx(), center = centre)
    }
}

@Composable
fun StudioBackground(background: BackgroundConfiguration, modifier: Modifier = Modifier) {
    val wallpaper =
        (background.source as? BackgroundSource.Wallpaper)?.let { source ->
            Wallpaper.of(source.id)?.let { ImageBitmap.imageResource(it.image) }
        }
    Canvas(modifier) { drawBackground(background.source, wallpaper) }
}
