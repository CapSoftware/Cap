package so.cap.kit

import kotlin.math.abs
import kotlin.math.max
import kotlin.math.min
import kotlin.math.roundToInt
import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable

@Serializable
enum class AnnotationType {
    @SerialName("arrow") ARROW,
    @SerialName("circle") CIRCLE,
    @SerialName("rectangle") RECTANGLE,
    @SerialName("text") TEXT,
    @SerialName("mask") MASK,
    @SerialName("draw") DRAW,
    @SerialName("highlight") HIGHLIGHT,
    @SerialName("line") LINE,
    @SerialName("step") STEP,
    @SerialName("spotlight") SPOTLIGHT,
    @SerialName("magnifier") MAGNIFIER,
}

@Serializable
enum class MaskType {
    @SerialName("blur") BLUR,
    @SerialName("pixelate") PIXELATE,
}

@Serializable data class AnnotationPoint(val x: Double, val y: Double)

@Serializable
data class Annotation(
    val id: String,
    val type: AnnotationType,
    val x: Double,
    val y: Double,
    val width: Double,
    val height: Double,
    val strokeColor: Rgb = Screenshots.DEFAULT_COLOR,
    val strokeWidth: Double = Screenshots.DEFAULT_STROKE,
    val text: String? = null,
    val maskType: MaskType? = null,
    val points: List<AnnotationPoint> = emptyList(),
    val bend: AnnotationPoint? = null,
    val rotation: Double = 0.0,
    val zoom: Double = Screenshots.DEFAULT_ZOOM,
) {
    val bounds: ScreenshotRect
        get() =
            if (type == AnnotationType.DRAW && points.isNotEmpty()) {
                val left = points.minOf { it.x }
                val top = points.minOf { it.y }
                ScreenshotRect(left, top, points.maxOf { it.x } - left, points.maxOf { it.y } - top)
            } else {
                ScreenshotRect(min(x, x + width), min(y, y + height), abs(width), abs(height))
            }

    fun moved(dx: Double, dy: Double): Annotation =
        copy(
            x = x + dx,
            y = y + dy,
            points = points.map { AnnotationPoint(it.x + dx, it.y + dy) },
            bend = bend?.let { AnnotationPoint(it.x + dx, it.y + dy) },
        )
}

@Serializable
data class ScreenshotRect(val x: Double, val y: Double, val width: Double, val height: Double) {
    val right: Double
        get() = x + width

    val bottom: Double
        get() = y + height

    val centre: AnnotationPoint
        get() = AnnotationPoint(x + width / 2, y + height / 2)

    fun contains(point: AnnotationPoint, slop: Double = 0.0): Boolean =
        point.x >= x - slop &&
            point.x <= right + slop &&
            point.y >= y - slop &&
            point.y <= bottom + slop

    fun intersects(other: ScreenshotRect): Boolean =
        x < other.right && other.x < right && y < other.bottom && other.y < bottom

    fun rounded(): ScreenshotRect {
        val left = x.roundToInt()
        val top = y.roundToInt()
        return ScreenshotRect(
            left.toDouble(),
            top.toDouble(),
            (right.roundToInt() - left).toDouble(),
            (bottom.roundToInt() - top).toDouble(),
        )
    }

    fun clamped(imageWidth: Int, imageHeight: Int, minimum: Double): ScreenshotRect {
        val left = x.coerceIn(0.0, max(0.0, imageWidth - minimum))
        val top = y.coerceIn(0.0, max(0.0, imageHeight - minimum))
        return ScreenshotRect(
            left,
            top,
            width.coerceIn(minimum, imageWidth - left),
            height.coerceIn(minimum, imageHeight - top),
        )
    }
}

@Serializable
data class ScreenshotProject(
    val id: String,
    val width: Int,
    val height: Int,
    val background: BackgroundConfiguration = Screenshots.DEFAULT_BACKGROUND,
    val aspectRatio: AspectRatio = AspectRatio.AUTO,
    val crop: ScreenshotRect? = null,
    val annotations: List<Annotation> = emptyList(),
    val insets: ScreenInsets? = null,
    val barColor: Rgb? = null,
) {
    val statusBar: StatusBarGeometry?
        get() = insets?.let { StatusBars.geometry(it, StudioTrack(width, height)) }

    val whole: ScreenshotRect
        get() = ScreenshotRect(0.0, 0.0, width.toDouble(), height.toDouble())

    val visible: ScreenshotRect
        get() = crop ?: whole

    val visibleTrack: StudioTrack
        get() =
            StudioTrack(
                visible.width.toInt().coerceAtLeast(1),
                visible.height.toInt().coerceAtLeast(1),
            )

    val unit: Double
        get() = Screenshots.unit(width, height)

    val drawingOrder: List<Annotation>
        get() = annotations.sortedBy { it.type.layer }

    fun step(id: String): Int =
        annotations.filter { it.type == AnnotationType.STEP }.indexOfFirst { it.id == id } + 1

    fun adding(annotation: Annotation): ScreenshotProject =
        copy(annotations = annotations + annotation)

    fun replacing(annotation: Annotation): ScreenshotProject =
        copy(annotations = annotations.map { if (it.id == annotation.id) annotation else it })

    fun removing(id: String): ScreenshotProject =
        copy(annotations = annotations.filterNot { it.id == id })

    fun cropping(rect: ScreenshotRect?): ScreenshotProject {
        if (rect != null && minOf(width, height) < Screenshots.MIN_CROP) return this
        val clamped =
            rect?.rounded()?.clamped(width, height, Screenshots.MIN_CROP)?.takeIf {
                it.width < width || it.height < height
            }
        return copy(crop = clamped)
    }

    fun touched(point: AnnotationPoint, slop: Double): Annotation? = drawingOrder.lastOrNull {
        it.type.solid && it.touches(point, slop)
    }

    fun topmost(point: AnnotationPoint, slop: Double): Annotation? =
        touched(point, slop) ?: drawingOrder.lastOrNull { it.covers(point, slop) }
}

object Screenshots {
    const val DEFAULT_STROKE = 6.0
    const val DEFAULT_ZOOM = 2.0
    const val MIN_CROP = 32.0
    const val MIN_ANNOTATION = 4.0
    const val TEXT_SCALE = 5.0
    const val STEP_SCALE = 5.0
    const val MAX_ZOOM = 4.0
    const val MIN_ZOOM = 1.5
    private const val REFERENCE = 400.0

    val DEFAULT_COLOR = Rgb(0x47, 0x85, 0xFF)
    val HIGHLIGHT_COLOR = Rgb(0xFF, 0xD6, 0x0A)

    val COLORS: List<Rgb> =
        listOf(
            DEFAULT_COLOR,
            Rgb(0xF2, 0x3B, 0x2F),
            Rgb(0xFF, 0x8A, 0x00),
            HIGHLIGHT_COLOR,
            Rgb(0x30, 0xA4, 0x6C),
            Rgb(0xFF, 0xFF, 0xFF),
            Rgb(0x11, 0x11, 0x11),
        )

    val DEFAULT_BACKGROUND =
        BackgroundConfiguration(
            source = BackgroundSource.None,
            padding = 0.0,
            rounding = 0.0,
            shadow = 0.0,
        )

    fun unit(width: Int, height: Int): Double = max(1.0, min(width, height) / REFERENCE)
}
