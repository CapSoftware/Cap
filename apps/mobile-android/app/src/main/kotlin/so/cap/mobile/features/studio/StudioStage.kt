package so.cap.mobile.features.studio

import androidx.annotation.DrawableRes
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
import androidx.compose.ui.draw.dropShadow
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.RoundRect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.ClipOp
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.Path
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
import androidx.compose.ui.res.imageResource
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.DpOffset
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import kotlin.math.PI
import kotlin.math.abs
import kotlin.math.cos
import kotlin.math.roundToInt
import kotlin.math.sin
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

@Composable
fun StudioStage(
    project: StudioProject,
    zoom: StudioZoom,
    modifier: Modifier = Modifier,
    focus: ZoomSegment? = null,
    onTapScreen: ((Double, Double) -> Unit)? = null,
    onMoveCamera: ((CameraPosition) -> Unit)? = null,
    camera: (@Composable (Modifier) -> Unit)? = null,
    overlay: (@Composable (Modifier) -> Unit)? = null,
    insets: InsetSpan? = null,
    screen: @Composable (Modifier) -> Unit,
) {
    val base = StudioLayout.baseSize(project)
    val text = rememberTextMeasurer()
    BoxWithConstraints(modifier, contentAlignment = Alignment.Center) {
        val density = LocalDensity.current
        val bounds = with(density) { Size(maxWidth.toPx(), maxHeight.toPx()) }
        val fit = minOf(bounds.width / base.width.toFloat(), bounds.height / base.height.toFloat())
        val output = StudioSize(base.width * fit, base.height * fit)
        val frame = StudioLayout.frame(project, output, zoom)
        val sizeDp =
            with(density) { IntSize(output.width.roundToInt(), output.height.roundToInt()) }
        Box(
            Modifier.requiredSize(
                    with(density) { sizeDp.width.toDp() },
                    with(density) { sizeDp.height.toDp() },
                )
                .clip(RoundedCornerShape(10.dp))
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
                if (device != null && style.punchHole) {
                    val hole =
                        DeviceFrames.punchHole(
                            frame.display,
                            statusBar?.placed(scale, frame.display.x, frame.display.y),
                        )
                    Canvas(Modifier.fillMaxSize()) { drawPunchHole(hole) }
                }
                if (focus != null) ZoomWindow(output, frame.display, focus)
            }
            val cameraRect = frame.camera
            if (camera != null && cameraRect != null) {
                CameraBubble(project, frame, cameraRect, onMoveCamera, camera)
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
    content: @Composable (Modifier) -> Unit,
) {
    val density = LocalDensity.current
    val haptics = LocalHapticFeedback.current
    var drag by remember { mutableStateOf(Offset.Zero) }
    val shape = RoundedCornerShape(with(density) { frame.cameraRadius.toFloat().toDp() })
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

fun DrawScope.drawBackground(source: BackgroundSource, wallpaper: ImageBitmap?) {
    when (source) {
        is BackgroundSource.Color -> drawRect(Color(source.value.argb))
        is BackgroundSource.Gradient -> drawRect(gradientBrush(source, size))
        is BackgroundSource.Wallpaper -> {
            if (wallpaper == null) {
                drawRect(Color.Black)
                return
            }
            val scale = maxOf(size.width / wallpaper.width, size.height / wallpaper.height)
            val drawn =
                IntSize(
                    (wallpaper.width * scale).roundToInt(),
                    (wallpaper.height * scale).roundToInt(),
                )
            drawImage(
                wallpaper,
                dstOffset =
                    IntOffset(
                        ((size.width - drawn.width) / 2).roundToInt(),
                        ((size.height - drawn.height) / 2).roundToInt(),
                    ),
                dstSize = drawn,
            )
        }
    }
}

fun gradientBrush(source: BackgroundSource.Gradient, size: Size): Brush {
    val radians = source.angle * PI / 180
    val direction = Offset(sin(radians).toFloat(), -cos(radians).toFloat())
    val length = abs(size.width * direction.x) + abs(size.height * direction.y)
    val centre = Offset(size.width / 2, size.height / 2)
    return Brush.linearGradient(
        listOf(Color(source.from.argb), Color(source.to.argb)),
        start = centre - direction * (length / 2),
        end = centre + direction * (length / 2),
    )
}

enum class Wallpaper(val id: String, @DrawableRes val image: Int, @DrawableRes val thumbnail: Int) {
    Blue1("blue/1", R.drawable.wallpaper_blue_1, R.drawable.wallpaper_blue_1_thumbnail),
    Blue3("blue/3", R.drawable.wallpaper_blue_3, R.drawable.wallpaper_blue_3_thumbnail),
    Purple2("purple/2", R.drawable.wallpaper_purple_2, R.drawable.wallpaper_purple_2_thumbnail),
    Purple5("purple/5", R.drawable.wallpaper_purple_5, R.drawable.wallpaper_purple_5_thumbnail),
    Orange1("orange/1", R.drawable.wallpaper_orange_1, R.drawable.wallpaper_orange_1_thumbnail),
    Orange4("orange/4", R.drawable.wallpaper_orange_4, R.drawable.wallpaper_orange_4_thumbnail),
    Dark2("dark/2", R.drawable.wallpaper_dark_2, R.drawable.wallpaper_dark_2_thumbnail),
    Dark5("dark/5", R.drawable.wallpaper_dark_5, R.drawable.wallpaper_dark_5_thumbnail);

    companion object {
        fun of(id: String): Wallpaper? = entries.firstOrNull { it.id == id }
    }
}
