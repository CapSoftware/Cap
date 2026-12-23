package so.cap.mobile.features.screenshot

import androidx.annotation.DrawableRes
import androidx.annotation.StringRes
import kotlin.math.ln
import kotlin.math.pow
import so.cap.kit.Annotation
import so.cap.kit.AnnotationType
import so.cap.kit.MaskType
import so.cap.kit.Rgb
import so.cap.kit.Screenshots
import so.cap.mobile.R

enum class MarkKind(
    @DrawableRes val icon: Int,
    @StringRes val label: Int,
    val type: AnnotationType,
    val mask: MaskType? = null,
) {
    ARROW(R.drawable.ic_arrow, R.string.screenshot_tool_arrow, AnnotationType.ARROW),
    BOX(R.drawable.ic_square, R.string.screenshot_tool_rectangle, AnnotationType.RECTANGLE),
    CIRCLE(R.drawable.ic_circle, R.string.screenshot_tool_circle, AnnotationType.CIRCLE),
    LINE(R.drawable.ic_line, R.string.screenshot_tool_line, AnnotationType.LINE),
    SPOTLIGHT(
        R.drawable.ic_spotlight,
        R.string.screenshot_tool_spotlight,
        AnnotationType.SPOTLIGHT,
    ),
    MAGNIFIER(
        R.drawable.ic_zoom,
        R.string.screenshot_tool_magnifier,
        AnnotationType.MAGNIFIER,
    ),
    TEXT(R.drawable.ic_text, R.string.screenshot_tool_text, AnnotationType.TEXT),
    PEN(R.drawable.ic_pen, R.string.screenshot_tool_pen, AnnotationType.DRAW),
    HIGHLIGHTER(
        R.drawable.ic_highlight,
        R.string.screenshot_tool_highlight,
        AnnotationType.HIGHLIGHT,
    ),
    STEP(R.drawable.ic_step, R.string.screenshot_tool_step, AnnotationType.STEP),
    BLUR(
        R.drawable.ic_blur,
        R.string.screenshot_tool_blur,
        AnnotationType.MASK,
        MaskType.BLUR,
    ),
    PIXELATE(
        R.drawable.ic_pixelate,
        R.string.screenshot_tool_pixelate,
        AnnotationType.MASK,
        MaskType.PIXELATE,
    ),
}

val Annotation.kind: MarkKind
    get() = MarkKind.entries.first { it.type == type && (it.mask == null || it.mask == maskType) }

enum class Tool(@StringRes val label: Int, vararg kinds: MarkKind) {
    ARROW(R.string.screenshot_tool_arrow, MarkKind.ARROW),
    SHAPE(
        R.string.screenshot_tool_shape,
        MarkKind.BOX,
        MarkKind.CIRCLE,
        MarkKind.LINE,
        MarkKind.SPOTLIGHT,
        MarkKind.MAGNIFIER,
    ),
    TEXT(R.string.screenshot_tool_text, MarkKind.TEXT),
    DRAW(R.string.screenshot_tool_draw, MarkKind.PEN, MarkKind.HIGHLIGHTER),
    STEP(R.string.screenshot_tool_step, MarkKind.STEP),
    HIDE(R.string.screenshot_tool_hide, MarkKind.BLUR, MarkKind.PIXELATE),
    CROP(R.string.screenshot_tool_crop),
    FRAME(R.string.screenshot_tool_frame);

    val kinds: List<MarkKind> = kinds.toList()

    companion object {
        fun of(kind: MarkKind): Tool = entries.first { kind in it.kinds }
    }
}

// Sizes are kept as a place on one scale from small to large, so what was chosen on one picture
// looks the same on another with more pixels.
enum class MarkSize(private val least: Double, private val most: Double, val usual: Double) {
    STROKE(2.0, 14.0, 0.46),
    TEXT(12.0 / Screenshots.TEXT_SCALE, 64.0 / Screenshots.TEXT_SCALE, 0.38),
    STEP(16.0 / Screenshots.STEP_SCALE, 60.0 / Screenshots.STEP_SCALE, 0.42),
    ZOOM(Screenshots.MIN_ZOOM, Screenshots.MAX_ZOOM, 0.3);

    fun at(place: Double, unit: Double): Double =
        least * (most / least).pow(place.coerceIn(0.0, 1.0)) * if (this == ZOOM) 1.0 else unit

    fun place(value: Double, unit: Double): Double {
        val size = value / if (this == ZOOM) 1.0 else unit
        return (ln(size / least) / ln(most / least)).coerceIn(0.0, 1.0)
    }
}

val AnnotationType.size: MarkSize?
    get() =
        when (this) {
            AnnotationType.ARROW,
            AnnotationType.LINE,
            AnnotationType.RECTANGLE,
            AnnotationType.CIRCLE,
            AnnotationType.DRAW -> MarkSize.STROKE
            AnnotationType.TEXT -> MarkSize.TEXT
            AnnotationType.STEP -> MarkSize.STEP
            AnnotationType.MAGNIFIER -> MarkSize.ZOOM
            AnnotationType.HIGHLIGHT,
            AnnotationType.MASK,
            AnnotationType.SPOTLIGHT -> null
        }

enum class ImageFormat(val type: String, val file: String) {
    PNG("image/png", "Screenshot.png"),
    JPEG("image/jpeg", "Screenshot.jpg"),
}

data class ScreenshotTaste(
    val tool: Tool = Tool.ARROW,
    val kinds: Map<Tool, MarkKind> = emptyMap(),
    val ink: Rgb = Screenshots.DEFAULT_COLOR,
    val marker: Rgb = Screenshots.HIGHLIGHT_COLOR,
    val sizes: Map<MarkSize, Double> = emptyMap(),
    val format: ImageFormat = ImageFormat.PNG,
) {
    fun kind(tool: Tool): MarkKind? = kinds[tool] ?: tool.kinds.firstOrNull()

    fun size(size: MarkSize): Double = sizes[size] ?: size.usual

    fun colour(type: AnnotationType): Rgb = if (type == AnnotationType.HIGHLIGHT) marker else ink
}

enum class Edit(@StringRes val label: Int) {
    ADD(R.string.screenshot_edit_add),
    MOVE(R.string.screenshot_edit_move),
    RESHAPE(R.string.screenshot_edit_reshape),
    COLOUR(R.string.screenshot_edit_colour),
    SIZE(R.string.screenshot_edit_size),
    CHANGE(R.string.screenshot_edit_change),
    WORDS(R.string.screenshot_edit_words),
    DUPLICATE(R.string.screenshot_edit_duplicate),
    DELETE(R.string.screenshot_edit_delete),
    TIDY(R.string.screenshot_edit_tidy),
    CROP(R.string.screenshot_edit_crop),
    FRAME(R.string.screenshot_edit_frame),
    STATUS_BAR(R.string.screenshot_edit_status_bar),
}

data class EditName(val edit: Edit, val kind: MarkKind? = null)
