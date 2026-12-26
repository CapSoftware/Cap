package so.cap.mobile.features.screenshot

import android.content.Context
import android.graphics.Bitmap
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.RoundRect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.BlendMode
import androidx.compose.ui.graphics.Canvas
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.FilterQuality
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.Shadow
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.drawscope.CanvasDrawScope
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.clipPath
import androidx.compose.ui.graphics.drawscope.clipRect
import androidx.compose.ui.graphics.drawscope.drawIntoCanvas
import androidx.compose.ui.graphics.nativeCanvas
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.res.imageResource
import androidx.compose.ui.text.TextMeasurer
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.drawText
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.font.createFontFamilyResolver
import androidx.compose.ui.text.intl.LocaleList
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.sp
import androidx.core.graphics.createBitmap
import androidx.core.graphics.scale
import kotlin.math.atan2
import kotlin.math.cos
import kotlin.math.hypot
import kotlin.math.roundToInt
import kotlin.math.sin
import so.cap.kit.Annotation
import so.cap.kit.AnnotationType
import so.cap.kit.BackgroundSource
import so.cap.kit.DeviceFrames
import so.cap.kit.DeviceGeometry
import so.cap.kit.MaskType
import so.cap.kit.ScreenshotProject
import so.cap.kit.ScreenshotRect
import so.cap.kit.StatusBarGeometry
import so.cap.kit.StatusBars
import so.cap.kit.StudioCircle
import so.cap.kit.StudioLayout
import so.cap.kit.StudioRect
import so.cap.kit.StudioSize
import so.cap.mobile.features.studio.SkyClouds
import so.cap.mobile.features.studio.Wallpaper
import so.cap.mobile.features.studio.drawBackground
import so.cap.mobile.features.studio.drawDeviceBody
import so.cap.mobile.features.studio.drawPunchHole
import so.cap.mobile.features.studio.drawStatusBar

class ScreenshotImages(
    val source: ImageBitmap,
    val blurred: ImageBitmap,
    val pixelated: ImageBitmap,
) {
    companion object {
        fun of(bitmap: Bitmap): ScreenshotImages {
            val blurred =
                bitmap.scale(
                    maxOf(1, bitmap.width / BLUR_DIVISOR),
                    maxOf(1, bitmap.height / BLUR_DIVISOR),
                )
            val pixelated =
                bitmap.scale(
                    maxOf(1, bitmap.width / PIXEL_DIVISOR),
                    maxOf(1, bitmap.height / PIXEL_DIVISOR),
                    filter = false,
                )
            return ScreenshotImages(
                bitmap.asImageBitmap(),
                blurred.asImageBitmap(),
                pixelated.asImageBitmap(),
            )
        }

        private const val BLUR_DIVISOR = 28
        private const val PIXEL_DIVISOR = 22
    }
}

class ScreenshotGeometry(
    val output: StudioSize,
    val display: StudioRect,
    val radius: Double,
    val visible: ScreenshotRect,
    val device: DeviceGeometry?,
) {
    val scale: Double
        get() = display.width / visible.width

    fun statusBar(project: ScreenshotProject): StatusBarGeometry? {
        val origin = toCanvas(0.0, 0.0)
        return project.statusBar?.placed(scale, origin.x.toDouble(), origin.y.toDouble())
    }

    fun punchHole(project: ScreenshotProject): StudioCircle? =
        if (visible.y > 0.0) null else DeviceFrames.punchHole(display, statusBar(project))

    fun toCanvas(x: Double, y: Double): Offset =
        Offset(
            (display.x + (x - visible.x) * scale).toFloat(),
            (display.y + (y - visible.y) * scale).toFloat(),
        )

    fun toImage(point: Offset): Pair<Double, Double> =
        (point.x - display.x) / scale + visible.x to (point.y - display.y) / scale + visible.y

    companion object {
        fun of(project: ScreenshotProject, output: StudioSize): ScreenshotGeometry {
            val display =
                StudioLayout.display(
                    project.visibleTrack,
                    project.background,
                    project.aspectRatio,
                    output,
                )
            val radius = StudioLayout.radius(project.background, display)
            return ScreenshotGeometry(
                output,
                display,
                radius,
                project.visible,
                StudioLayout.device(project.background, display, radius),
            )
        }

        fun fit(project: ScreenshotProject, bounds: Size): StudioSize {
            val base =
                StudioLayout.baseSize(project.visibleTrack, project.background, project.aspectRatio)
            val fit = minOf(bounds.width / base.width, bounds.height / base.height)
            return StudioSize(base.width * fit, base.height * fit)
        }
    }
}

fun renderScreenshot(
    context: Context,
    project: ScreenshotProject,
    images: ScreenshotImages,
): Bitmap {
    val base = StudioLayout.baseSize(project.visibleTrack, project.background, project.aspectRatio)
    val width = base.width.roundToInt().coerceAtLeast(1)
    val height = base.height.roundToInt().coerceAtLeast(1)
    val bitmap = createBitmap(width, height)
    val density = Density(1f)
    val wallpaper =
        (project.background.source as? BackgroundSource.Wallpaper)
            ?.let { Wallpaper.of(it.id) }
            ?.let { ImageBitmap.imageResource(context.resources, it.image) }
    val text =
        TextMeasurer(
            createFontFamilyResolver(context),
            LocaleList(context.resources.configuration.locales.toLanguageTags()),
            density,
            LayoutDirection.Ltr,
        )
    val geometry = ScreenshotGeometry.of(project, StudioSize(width.toDouble(), height.toDouble()))
    CanvasDrawScope().draw(
        density,
        LayoutDirection.Ltr,
        Canvas(bitmap.asImageBitmap()),
        Size(width.toFloat(), height.toFloat()),
    ) {
        drawScreenshot(project, images, wallpaper, text, geometry)
    }
    return bitmap
}

fun DrawScope.drawScreenshot(
    project: ScreenshotProject,
    images: ScreenshotImages,
    wallpaper: ImageBitmap?,
    text: TextMeasurer,
    geometry: ScreenshotGeometry,
    hidden: String? = null,
) {
    drawBackground(project.background.source, wallpaper, SkyClouds.SCREENSHOT)
    val display = geometry.display
    val card =
        RoundRect(
            Rect(
                Offset(display.x.toFloat(), display.y.toFloat()),
                Size(display.width.toFloat(), display.height.toFloat()),
            ),
            CornerRadius(geometry.radius.toFloat()),
        )
    val device = geometry.device
    val body = device?.body ?: display
    val bodyRadius = (device?.bodyRadius ?: geometry.radius).toFloat()
    val shadow = StudioLayout.shadow(project.background, body)
    if (shadow.opacity > 0) {
        drawIntoCanvas { canvas ->
            val paint =
                android.graphics.Paint(android.graphics.Paint.ANTI_ALIAS_FLAG).apply {
                    color = android.graphics.Color.BLACK
                    setShadowLayer(
                        maxOf(1f, shadow.blur.toFloat()),
                        0f,
                        shadow.offsetY.toFloat(),
                        Color.Black.copy(alpha = shadow.opacity.toFloat()).toArgb(),
                    )
                }
            canvas.nativeCanvas.drawRoundRect(
                body.x.toFloat(),
                body.y.toFloat(),
                body.right.toFloat(),
                body.bottom.toFloat(),
                bodyRadius,
                bodyRadius,
                paint,
            )
        }
    }
    val style = project.background.device
    val statusBar = geometry.statusBar(project)
    val cleanBar = statusBar?.takeIf { style.cleanStatusBar }?.let(StatusBars::layout)
    if (device != null) drawDeviceBody(device, style.finish)
    val clip = Path().apply { addRoundRect(card) }
    clipPath(clip) {
        drawSource(images.source, geometry, FilterQuality.High)
        cleanBar?.let { drawStatusBar(it, project.barColor, text) }
        for (annotation in project.annotations) {
            if (annotation.id == hidden) continue
            drawAnnotation(annotation, images, geometry, text)
            if (annotation.type == AnnotationType.MASK) {
                val box = annotation.bounds
                val topLeft = geometry.toCanvas(box.x, box.y)
                clipRect(
                    topLeft.x,
                    topLeft.y,
                    topLeft.x + (box.width * geometry.scale).toFloat(),
                    topLeft.y + (box.height * geometry.scale).toFloat(),
                ) {
                    cleanBar?.let { drawStatusBar(it, project.barColor, text) }
                }
            }
        }
    }
    if (device != null && style.punchHole) {
        geometry.punchHole(project)?.let { hole -> clipPath(clip) { drawPunchHole(hole) } }
    }
}

private fun DrawScope.drawSource(
    image: ImageBitmap,
    geometry: ScreenshotGeometry,
    quality: FilterQuality,
) {
    val topLeft = geometry.toCanvas(0.0, 0.0)
    drawImage(
        image,
        dstOffset = IntOffset(topLeft.x.roundToInt(), topLeft.y.roundToInt()),
        dstSize =
            IntSize(
                (image.width * geometry.scale).roundToInt(),
                (image.height * geometry.scale).roundToInt(),
            ),
        filterQuality = quality,
    )
}

fun DrawScope.drawAnnotation(
    annotation: Annotation,
    images: ScreenshotImages,
    geometry: ScreenshotGeometry,
    text: TextMeasurer,
) {
    val scale = geometry.scale.toFloat()
    val color = Color(annotation.strokeColor.argb)
    val stroke = (annotation.strokeWidth * scale).toFloat()
    val box = annotation.bounds
    val topLeft = geometry.toCanvas(box.x, box.y)
    val size = Size((box.width * scale).toFloat(), (box.height * scale).toFloat())
    when (annotation.type) {
        AnnotationType.RECTANGLE ->
            drawRoundRect(
                color,
                topLeft,
                size,
                CornerRadius(stroke),
                style = Stroke(stroke, join = StrokeJoin.Round),
            )
        AnnotationType.CIRCLE -> drawOval(color, topLeft, size, style = Stroke(stroke))
        AnnotationType.HIGHLIGHT ->
            drawRoundRect(
                color.copy(alpha = 0.42f),
                topLeft,
                size,
                CornerRadius(stroke / 2),
                blendMode = BlendMode.Multiply,
            )
        AnnotationType.ARROW -> {
            val start = geometry.toCanvas(annotation.x, annotation.y)
            val end =
                geometry.toCanvas(annotation.x + annotation.width, annotation.y + annotation.height)
            drawArrow(start, end, stroke, color)
        }
        AnnotationType.DRAW -> {
            if (annotation.points.isEmpty()) return
            val path = Path()
            annotation.points.forEachIndexed { index, point ->
                val at = geometry.toCanvas(point.x, point.y)
                if (index == 0) path.moveTo(at.x, at.y) else path.lineTo(at.x, at.y)
            }
            drawPath(
                path,
                color,
                style = Stroke(stroke, cap = StrokeCap.Round, join = StrokeJoin.Round),
            )
        }
        AnnotationType.MASK -> {
            val source =
                if (annotation.maskType == MaskType.PIXELATE) images.pixelated else images.blurred
            clipRect(topLeft.x, topLeft.y, topLeft.x + size.width, topLeft.y + size.height) {
                drawMasked(
                    source,
                    images.source,
                    geometry,
                    annotation.maskType == MaskType.PIXELATE,
                )
            }
        }
        AnnotationType.TEXT -> {
            val content = annotation.text.orEmpty()
            if (content.isEmpty()) return
            val layout =
                text.measure(
                    content,
                    TextStyle(
                        color = color,
                        fontSize =
                            (annotation.strokeWidth * TEXT_SCALE * scale / density / fontScale).sp,
                        fontWeight = FontWeight.Bold,
                        shadow =
                            Shadow(Color.Black.copy(alpha = 0.35f), Offset(0f, stroke / 3), stroke),
                    ),
                )
            drawText(layout, topLeft = geometry.toCanvas(annotation.x, annotation.y))
        }
    }
}

private fun DrawScope.drawMasked(
    small: ImageBitmap,
    source: ImageBitmap,
    geometry: ScreenshotGeometry,
    pixelated: Boolean,
) {
    val topLeft = geometry.toCanvas(0.0, 0.0)
    val width = (source.width * geometry.scale).roundToInt()
    val height = (source.height * geometry.scale).roundToInt()
    drawImage(
        small,
        dstOffset = IntOffset(topLeft.x.roundToInt(), topLeft.y.roundToInt()),
        dstSize = IntSize(width, height),
        filterQuality = if (pixelated) FilterQuality.None else FilterQuality.High,
    )
}

fun DrawScope.drawArrow(start: Offset, end: Offset, stroke: Float, color: Color) {
    val length = hypot(end.x - start.x, end.y - start.y)
    if (length < 1f) return
    val angle = atan2(end.y - start.y, end.x - start.x)
    val head = maxOf(stroke * 3.2f, 14f).coerceAtMost(length * 0.6f)
    val base = Offset(end.x - head * 0.8f * cos(angle), end.y - head * 0.8f * sin(angle))
    drawLine(color, start, base, strokeWidth = stroke, cap = StrokeCap.Round)
    val wing = 0.5f
    val left = Offset(end.x - head * cos(angle - wing), end.y - head * sin(angle - wing))
    val right = Offset(end.x - head * cos(angle + wing), end.y - head * sin(angle + wing))
    val path =
        Path().apply {
            moveTo(end.x, end.y)
            lineTo(left.x, left.y)
            lineTo(right.x, right.y)
            close()
        }
    drawPath(path, color)
    drawPath(path, color, style = Stroke(stroke / 2, join = StrokeJoin.Round))
}

fun textSize(text: TextMeasurer, annotation: Annotation): Pair<Double, Double> {
    val size =
        text
            .measure(
                annotation.text.orEmpty(),
                TextStyle(
                    fontSize = (annotation.strokeWidth * TEXT_SCALE).sp,
                    fontWeight = FontWeight.Bold,
                ),
                density = Density(1f),
            )
            .size
    return size.width.toDouble() to size.height.toDouble()
}

private const val TEXT_SCALE = 5.0
