package so.cap.kit

import kotlin.math.abs
import kotlin.math.max
import kotlin.math.min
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
        copy(x = x + dx, y = y + dy, points = points.map { AnnotationPoint(it.x + dx, it.y + dy) })

    fun hit(point: AnnotationPoint, slop: Double): Boolean {
        val box = bounds
        return point.x >= box.x - slop &&
            point.x <= box.x + box.width + slop &&
            point.y >= box.y - slop &&
            point.y <= box.y + box.height + slop
    }
}

@Serializable
data class ScreenshotRect(val x: Double, val y: Double, val width: Double, val height: Double) {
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

    val visible: ScreenshotRect
        get() = crop ?: ScreenshotRect(0.0, 0.0, width.toDouble(), height.toDouble())

    val visibleTrack: StudioTrack
        get() =
            StudioTrack(
                visible.width.toInt().coerceAtLeast(1),
                visible.height.toInt().coerceAtLeast(1),
            )

    fun adding(annotation: Annotation): ScreenshotProject =
        copy(annotations = annotations + annotation)

    fun replacing(annotation: Annotation): ScreenshotProject =
        copy(annotations = annotations.map { if (it.id == annotation.id) annotation else it })

    fun removing(id: String): ScreenshotProject =
        copy(annotations = annotations.filterNot { it.id == id })

    fun cropping(rect: ScreenshotRect?): ScreenshotProject {
        if (rect != null && minOf(width, height) < Screenshots.MIN_CROP) return this
        val clamped = rect?.clamped(width, height, Screenshots.MIN_CROP)
        return copy(crop = clamped?.takeIf { it.width < width || it.height < height })
    }

    fun topmost(point: AnnotationPoint, slop: Double): Annotation? = annotations.lastOrNull {
        it.hit(point, slop)
    }
}

object Screenshots {
    const val DEFAULT_STROKE = 6.0
    const val MIN_CROP = 32.0
    const val MIN_ANNOTATION = 4.0
    val DEFAULT_COLOR = Rgb(0x47, 0x85, 0xFF)
    val HIGHLIGHT_COLOR = Rgb(0xFF, 0xD6, 0x0A)

    val COLORS: List<Rgb> =
        listOf(
            DEFAULT_COLOR,
            Rgb(0x2E, 0xB4, 0xFF),
            HIGHLIGHT_COLOR,
            Rgb(0xFF, 0x8A, 0x00),
            Rgb(0x30, 0xA4, 0x6C),
            Rgb(0xFF, 0xFF, 0xFF),
            Rgb(0x11, 0x11, 0x11),
        )

    val DEFAULT_BACKGROUND =
        BackgroundConfiguration(
            source = Studio.SKY_WALLPAPER,
            padding = 10.0,
            rounding = 10.0,
            shadow = 60.0,
        )
}
