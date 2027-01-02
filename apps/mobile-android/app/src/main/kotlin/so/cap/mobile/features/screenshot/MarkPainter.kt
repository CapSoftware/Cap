package so.cap.mobile.features.screenshot

import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.BlendMode
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Matrix
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.Shadow
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.Fill
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.rotate
import androidx.compose.ui.graphics.lerp
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.text.TextMeasurer
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.drawText
import androidx.compose.ui.text.style.LineHeightStyle
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.em
import androidx.compose.ui.unit.sp
import kotlin.math.max
import kotlin.math.min
import kotlin.math.roundToInt
import so.cap.kit.Annotation
import so.cap.kit.AnnotationPoint
import so.cap.kit.AnnotationType
import so.cap.kit.Arrows
import so.cap.kit.Curves
import so.cap.kit.Rgb
import so.cap.kit.ScreenshotProject
import so.cap.kit.Screenshots
import so.cap.kit.bright
import so.cap.kit.centre
import so.cap.kit.end
import so.cap.kit.start
import so.cap.mobile.designsystem.CapType

class MarkPainter(
    private val text: TextMeasurer,
    private val project: ScreenshotProject,
    private val images: ScreenshotImages,
) {
    /** The space a mark takes with its rim and shade, in picture pixels. */
    fun reach(mark: Annotation): Rect {
        val box = mark.bounds.toRect()
        val ink = mark.strokeWidth.toFloat()
        val rim = rimWidth(mark)
        val unit = project.unit.toFloat()
        val bent = mark.bend?.let { Curves.control(mark.start, mark.end, it) }
        val whole =
            when (mark.type) {
                AnnotationType.ARROW -> box.including(bent).inflate(ink * HEAD_REACH + rim)
                AnnotationType.TEXT -> box.inflate(fontSize(mark).toFloat() * GLYPH_REACH)
                AnnotationType.MAGNIFIER -> box.inflate(unit * SHADE_REACH)
                AnnotationType.MASK,
                AnnotationType.HIGHLIGHT,
                AnnotationType.STEP -> box
                else -> box.including(bent).inflate(ink / 2 + rim)
            }
        if (mark.rotation == 0.0) return whole.inflate(1f)
        val turned =
            Matrix().apply {
                translate(box.center.x, box.center.y)
                rotateZ(mark.rotation.toFloat())
                translate(-box.center.x, -box.center.y)
            }
        return turned.map(whole).inflate(1f)
    }

    private fun Rect.including(point: AnnotationPoint?): Rect {
        point ?: return this
        val x = point.x.toFloat()
        val y = point.y.toFloat()
        return Rect(min(left, x), min(top, y), max(right, x), max(bottom, y))
    }

    fun DrawScope.draw(mark: Annotation, step: Int) {
        val pivot = Offset(mark.centre.x.toFloat(), mark.centre.y.toFloat())
        rotate(mark.rotation.toFloat(), pivot) {
            when (mark.type) {
                AnnotationType.ARROW -> drawArrow(mark)
                AnnotationType.LINE -> drawInked(mark, line(mark))
                AnnotationType.DRAW -> drawInked(mark, freehand(mark.points))
                AnnotationType.RECTANGLE -> drawBox(mark)
                AnnotationType.CIRCLE -> drawRing(mark)
                AnnotationType.TEXT -> drawWords(mark)
                AnnotationType.STEP -> drawStep(mark, step)
                AnnotationType.HIGHLIGHT -> drawHighlight(mark)
                AnnotationType.MASK,
                AnnotationType.SPOTLIGHT,
                AnnotationType.MAGNIFIER -> Unit
            }
        }
    }

    private fun DrawScope.drawArrow(mark: Annotation) {
        val outline = Arrows.outline(mark.start, mark.end, mark.bend, mark.strokeWidth)
        if (outline.isEmpty()) return
        val path =
            Path().apply {
                outline.forEachIndexed { index, point ->
                    if (index == 0) moveTo(point.x.toFloat(), point.y.toFloat())
                    else lineTo(point.x.toFloat(), point.y.toFloat())
                }
                close()
            }
        val edge = (mark.strokeWidth * Arrows.EDGE).toFloat()
        val ink = Color(mark.strokeColor.argb)
        val rim = rimWidth(mark)
        drawPath(
            path,
            rimColour(mark.strokeColor),
            style = Stroke(edge + 2 * rim, join = StrokeJoin.Round),
        )
        drawPath(path, ink, style = Stroke(edge, join = StrokeJoin.Round))
        drawPath(path, ink)
    }

    private fun line(mark: Annotation): Path =
        Path().apply {
            moveTo(mark.start.x.toFloat(), mark.start.y.toFloat())
            val bend = mark.bend
            if (bend == null) lineTo(mark.end.x.toFloat(), mark.end.y.toFloat())
            else {
                val control = Curves.control(mark.start, mark.end, bend)
                quadraticTo(
                    control.x.toFloat(),
                    control.y.toFloat(),
                    mark.end.x.toFloat(),
                    mark.end.y.toFloat(),
                )
            }
        }

    private fun freehand(points: List<AnnotationPoint>): Path =
        Path().apply {
            val first = points.firstOrNull() ?: return@apply
            moveTo(first.x.toFloat(), first.y.toFloat())
            if (points.size < 3) {
                lineTo(points.last().x.toFloat(), points.last().y.toFloat())
                return@apply
            }
            for (index in 1 until points.lastIndex) {
                val point = points[index]
                val next = points[index + 1]
                val last = index == points.lastIndex - 1
                quadraticTo(
                    point.x.toFloat(),
                    point.y.toFloat(),
                    (if (last) next.x else (point.x + next.x) / 2).toFloat(),
                    (if (last) next.y else (point.y + next.y) / 2).toFloat(),
                )
            }
        }

    private fun DrawScope.drawInked(mark: Annotation, path: Path) {
        val width = mark.strokeWidth.toFloat()
        drawPath(path, rimColour(mark.strokeColor), style = round(width + 2 * rimWidth(mark)))
        drawPath(path, Color(mark.strokeColor.argb), style = round(width))
    }

    private fun round(width: Float) = Stroke(width, cap = StrokeCap.Round, join = StrokeJoin.Round)

    private fun DrawScope.drawBox(mark: Annotation) {
        val box = mark.bounds.toRect()
        val width = mark.strokeWidth.toFloat()
        val corner = CornerRadius(min(width * 1.4f, box.minDimension / 2))
        drawRoundRect(
            rimColour(mark.strokeColor),
            box.topLeft,
            box.size,
            corner,
            Stroke(width + 2 * rimWidth(mark)),
        )
        drawRoundRect(
            Color(mark.strokeColor.argb),
            box.topLeft,
            box.size,
            corner,
            Stroke(width),
        )
    }

    private fun DrawScope.drawRing(mark: Annotation) {
        val box = mark.bounds.toRect()
        val width = mark.strokeWidth.toFloat()
        drawOval(
            rimColour(mark.strokeColor),
            box.topLeft,
            box.size,
            style = Stroke(width + 2 * rimWidth(mark)),
        )
        drawOval(Color(mark.strokeColor.argb), box.topLeft, box.size, style = Stroke(width))
    }

    private fun DrawScope.drawWords(mark: Annotation) {
        if (mark.text.isNullOrEmpty()) return
        val layout = text.words(mark, project)
        val box = mark.bounds.toRect()
        drawWords(layout, box.topLeft, mark)
    }

    private fun DrawScope.drawStep(mark: Annotation, step: Int) {
        val box = mark.bounds.toRect()
        val radius = box.minDimension / 2
        val ink = Color(mark.strokeColor.argb)
        val rim = max(1f, project.unit.toFloat() * STEP_RIM)
        drawCircle(rimColour(mark.strokeColor), radius, box.center)
        drawCircle(ink, radius - rim, box.center)
        val number = step.toString()
        val share = if (number.length > 1) 0.92f else 1.12f
        val layout =
            text.measure(
                number,
                CapType.control.copy(
                    fontSize = (radius * share).sp,
                    lineHeight = (radius * share).sp,
                    letterSpacing = (-0.02).em,
                ),
                density = PIXELS,
                softWrap = false,
            )
        drawText(
            layout,
            if (mark.strokeColor.bright) Dark else Color.White,
            Offset(
                box.center.x - layout.size.width / 2f,
                box.center.y - layout.size.height / 2f,
            ),
        )
    }

    // A real pen darkens paper. On a dark app that would vanish, so there it lights the area up.
    private fun DrawScope.drawHighlight(mark: Annotation) {
        val box = mark.bounds.toRect()
        val ink = Color(mark.strokeColor.argb)
        val light = images.map.brightness(mark.bounds) > HALF
        drawRoundRect(
            if (light) lerp(ink, Color.White, 0.28f) else lerp(Color.Black, ink, 0.5f),
            box.topLeft,
            box.size,
            CornerRadius(min(project.unit.toFloat() * 2.5f, box.minDimension / 2)),
            blendMode = if (light) BlendMode.Multiply else BlendMode.Screen,
        )
    }

    fun DrawScope.drawLensShade(centre: Offset, radius: Float) {
        val unit = project.unit.toFloat()
        for (step in 1..SHADE_STEPS) {
            drawCircle(
                Color.Black.copy(alpha = 0.05f),
                radius + unit * step * 1.1f,
                Offset(centre.x, centre.y + unit * 1.5f),
            )
        }
    }

    fun DrawScope.drawLensRing(centre: Offset, radius: Float) {
        val unit = project.unit.toFloat()
        drawCircle(Color.White, radius - unit, centre, style = Stroke(unit * 2))
        drawCircle(
            Color.Black.copy(alpha = 0.22f),
            radius - unit * 2,
            centre,
            style = Stroke(unit * 0.5f),
        )
    }

    private fun rimWidth(mark: Annotation): Float =
        (mark.strokeWidth * RIM).coerceIn(project.unit * 0.55, project.unit * 1.5).toFloat()

    companion object {
        private const val RIM = 0.2
        private const val STEP_RIM = 1.1f
        private const val HALF = 0.5
        private const val SHADE_STEPS = 5
        private const val HEAD_REACH = 2.2f
        private const val GLYPH_REACH = 0.3f
        private const val SHADE_REACH = 7.5f
    }
}

private val PIXELS = Density(1f)
private val Dark = Color(0xFF0A0C10)
private val Night = Color(0xFF182238)
private const val TEXT_WIDTH = 0.92
private const val PALE = 170
private const val DEPTH = 0.3f

private val Rgb.pale: Boolean
    get() = 0.2126 * red + 0.7152 * green + 0.0722 * blue > PALE

// A mark holds on any picture without a box behind it. Most inks do that with a white rim. The
// palest get a thin one in their own colour, only much deeper, because black would soil them.
fun rimColour(ink: Rgb): Color {
    if (!ink.pale) return Color.White.copy(alpha = 0.94f)
    val colour = Color(ink.argb)
    if (ink.red == ink.blue && ink.green == ink.blue) return Night
    return Color(colour.red * DEPTH, colour.green * DEPTH, colour.blue * DEPTH)
}

fun fontSize(mark: Annotation): Double = mark.strokeWidth * Screenshots.TEXT_SCALE

fun wordsWidth(project: ScreenshotProject): Int = max(1, (project.width * TEXT_WIDTH).roundToInt())

fun wordsStyle(mark: Annotation, density: Float = 1f): TextStyle =
    CapType.control.copy(
        fontSize = (fontSize(mark) / density).sp,
        lineHeight = 1.16.em,
        letterSpacing = (-0.012).em,
        lineHeightStyle =
            LineHeightStyle(LineHeightStyle.Alignment.Center, LineHeightStyle.Trim.None),
    )

fun TextMeasurer.words(mark: Annotation, project: ScreenshotProject): TextLayoutResult =
    measure(
        mark.text.orEmpty(),
        wordsStyle(mark),
        constraints = Constraints(maxWidth = wordsWidth(project)),
        density = PIXELS,
    )

fun DrawScope.drawWords(layout: TextLayoutResult, at: Offset, mark: Annotation) {
    drawWordsRim(layout, at, mark)
    drawText(layout, Color(mark.strokeColor.argb), at, drawStyle = Fill)
}

fun DrawScope.drawWordsRim(layout: TextLayoutResult, at: Offset, mark: Annotation) {
    val size = fontSize(mark).toFloat()
    val pale = mark.strokeColor.pale
    val colour = rimColour(mark.strokeColor)
    val rim = max(0.75f, size * if (pale) PALE_RIM else TEXT_RIM)
    drawText(
        layout,
        colour,
        at,
        shadow =
            if (pale) Shadow(colour.copy(alpha = SHADE), Offset.Zero, size * SHADE_WIDTH)
            else Shadow.None,
        drawStyle = Stroke(rim * 2, join = StrokeJoin.Round, cap = StrokeCap.Round),
    )
}

private const val TEXT_RIM = 0.075f
private const val PALE_RIM = 0.04f
private const val SHADE = 0.4f
private const val SHADE_WIDTH = 0.16f

fun wordsSize(
    text: TextMeasurer,
    mark: Annotation,
    project: ScreenshotProject,
): Pair<Double, Double> {
    val size: Size =
        text.words(mark, project).size.let { Size(it.width.toFloat(), it.height.toFloat()) }
    return size.width.toDouble() to size.height.toDouble()
}
