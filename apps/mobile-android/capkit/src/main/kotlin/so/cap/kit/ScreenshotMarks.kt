package so.cap.kit

import kotlin.math.PI
import kotlin.math.abs
import kotlin.math.atan2
import kotlin.math.cos
import kotlin.math.hypot
import kotlin.math.max
import kotlin.math.min
import kotlin.math.round
import kotlin.math.sin
import kotlin.math.sqrt

val AnnotationType.layer: Int
    get() =
        when (this) {
            AnnotationType.MASK -> 0
            AnnotationType.SPOTLIGHT -> 1
            AnnotationType.HIGHLIGHT -> 2
            else -> 3
        }

val AnnotationType.solid: Boolean
    get() = layer == 3

val AnnotationType.linear: Boolean
    get() = this == AnnotationType.ARROW || this == AnnotationType.LINE

val AnnotationType.turns: Boolean
    get() =
        this == AnnotationType.TEXT ||
            this == AnnotationType.RECTANGLE ||
            this == AnnotationType.CIRCLE

val AnnotationType.round: Boolean
    get() = this == AnnotationType.STEP || this == AnnotationType.MAGNIFIER

val AnnotationType.coloured: Boolean
    get() =
        this != AnnotationType.MASK &&
            this != AnnotationType.SPOTLIGHT &&
            this != AnnotationType.MAGNIFIER

val AnnotationType.sized: Boolean
    get() =
        this != AnnotationType.MASK &&
            this != AnnotationType.SPOTLIGHT &&
            this != AnnotationType.HIGHLIGHT

val Annotation.start: AnnotationPoint
    get() = AnnotationPoint(x, y)

val Annotation.end: AnnotationPoint
    get() = AnnotationPoint(x + width, y + height)

val Annotation.middle: AnnotationPoint
    get() = bend ?: AnnotationPoint(x + width / 2, y + height / 2)

val Annotation.centre: AnnotationPoint
    get() = bounds.centre

fun AnnotationPoint.distance(other: AnnotationPoint): Double = hypot(x - other.x, y - other.y)

fun AnnotationPoint.turned(around: AnnotationPoint, degrees: Double): AnnotationPoint {
    if (degrees == 0.0) return this
    val radians = degrees * PI / 180
    val dx = x - around.x
    val dy = y - around.y
    return AnnotationPoint(
        around.x + dx * cos(radians) - dy * sin(radians),
        around.y + dx * sin(radians) + dy * cos(radians),
    )
}

fun distanceToPath(point: AnnotationPoint, path: List<AnnotationPoint>): Double {
    if (path.isEmpty()) return Double.POSITIVE_INFINITY
    if (path.size == 1) return point.distance(path[0])
    var best = Double.POSITIVE_INFINITY
    for (index in 1 until path.size) {
        best = min(best, distanceToSegment(point, path[index - 1], path[index]))
    }
    return best
}

private fun distanceToSegment(
    point: AnnotationPoint,
    from: AnnotationPoint,
    to: AnnotationPoint,
): Double {
    val dx = to.x - from.x
    val dy = to.y - from.y
    val length = dx * dx + dy * dy
    if (length == 0.0) return point.distance(from)
    val along = (((point.x - from.x) * dx + (point.y - from.y) * dy) / length).coerceIn(0.0, 1.0)
    return hypot(point.x - from.x - along * dx, point.y - from.y - along * dy)
}

fun Annotation.touches(point: AnnotationPoint, slop: Double): Boolean {
    val reach = slop + strokeWidth / 2
    val local = point.turned(centre, -rotation)
    val box = bounds
    return when (type) {
        AnnotationType.ARROW,
        AnnotationType.LINE -> distanceToPath(point, curve()) <= reach
        AnnotationType.DRAW -> distanceToPath(point, points) <= reach
        AnnotationType.RECTANGLE ->
            distanceToPath(
                local,
                listOf(
                    AnnotationPoint(box.x, box.y),
                    AnnotationPoint(box.right, box.y),
                    AnnotationPoint(box.right, box.bottom),
                    AnnotationPoint(box.x, box.bottom),
                    AnnotationPoint(box.x, box.y),
                ),
            ) <= reach
        AnnotationType.CIRCLE -> distanceToPath(local, ellipse(box)) <= reach
        AnnotationType.STEP,
        AnnotationType.MAGNIFIER ->
            point.distance(box.centre) <= min(box.width, box.height) / 2 + slop
        AnnotationType.TEXT,
        AnnotationType.MASK,
        AnnotationType.HIGHLIGHT,
        AnnotationType.SPOTLIGHT -> box.contains(local, slop)
    }
}

fun Annotation.covers(point: AnnotationPoint, slop: Double): Boolean =
    if (type.linear || type == AnnotationType.DRAW) touches(point, slop)
    else bounds.contains(point.turned(centre, -rotation), slop)

private fun ellipse(box: ScreenshotRect): List<AnnotationPoint> =
    (0..ELLIPSE_STEPS).map {
        val angle = 2 * PI * it / ELLIPSE_STEPS
        AnnotationPoint(
            box.centre.x + box.width / 2 * cos(angle),
            box.centre.y + box.height / 2 * sin(angle),
        )
    }

fun Annotation.curve(): List<AnnotationPoint> = Curves.sample(start, end, bend)

object Curves {
    private const val STEPS = 40

    fun control(
        start: AnnotationPoint,
        end: AnnotationPoint,
        bend: AnnotationPoint,
    ): AnnotationPoint =
        AnnotationPoint(
            2 * bend.x - (start.x + end.x) / 2,
            2 * bend.y - (start.y + end.y) / 2,
        )

    fun sample(
        start: AnnotationPoint,
        end: AnnotationPoint,
        bend: AnnotationPoint?,
    ): List<AnnotationPoint> {
        bend ?: return listOf(start, end)
        val control = control(start, end, bend)
        return (0..STEPS).map {
            val t = it.toDouble() / STEPS
            val u = 1 - t
            AnnotationPoint(
                u * u * start.x + 2 * u * t * control.x + t * t * end.x,
                u * u * start.y + 2 * u * t * control.y + t * t * end.y,
            )
        }
    }

    fun straightened(
        start: AnnotationPoint,
        end: AnnotationPoint,
        bend: AnnotationPoint,
        tolerance: Double,
    ): AnnotationPoint? {
        val length = start.distance(end)
        if (length == 0.0) return null
        val off =
            abs((end.x - start.x) * (start.y - bend.y) - (start.x - bend.x) * (end.y - start.y)) /
                length
        return bend.takeIf { off > tolerance }
    }
}

object Arrows {
    const val EDGE = 0.36
    private const val HEAD = 4.1
    private const val HEAD_SPREAD = 0.45
    private const val NOTCH = 0.8
    private const val TAIL = 0.16
    private const val NECK = 0.52
    private const val STEPS = 28

    fun outline(
        start: AnnotationPoint,
        end: AnnotationPoint,
        bend: AnnotationPoint?,
        width: Double,
    ): List<AnnotationPoint> {
        val path = Curves.sample(start, end, bend)
        val lengths = DoubleArray(path.size)
        for (index in 1 until path.size) {
            lengths[index] = lengths[index - 1] + path[index].distance(path[index - 1])
        }
        val total = lengths.last()
        if (total < 1.0) return emptyList()
        val edge = width * EDGE / 2
        val tip = max(total - edge, total * 0.5)
        val head = min(width * HEAD, tip * 0.6)
        val thickness = min(width, head / HEAD * 1.35)
        val back = at(path, lengths, tip - head)
        val point = at(path, lengths, tip)
        val angle = atan2(point.y - back.y, point.x - back.x)
        val neck = tip - head * NOTCH
        val left = mutableListOf<AnnotationPoint>()
        val right = mutableListOf<AnnotationPoint>()
        for (step in 0..STEPS) {
            val along = neck * step / STEPS
            val centre = at(path, lengths, along)
            val direction = direction(path, lengths, along)
            val half =
                max(0.1, thickness * (TAIL + (NECK - TAIL) * sqrt(step.toDouble() / STEPS)) - edge)
            left += offset(centre, direction, -half)
            right += offset(centre, direction, half)
        }
        val spread = head * HEAD_SPREAD
        left += offset(back, angle, -spread)
        right += offset(back, angle, spread)
        return left + point + right.reversed()
    }

    private fun offset(point: AnnotationPoint, angle: Double, by: Double): AnnotationPoint =
        AnnotationPoint(point.x - sin(angle) * by, point.y + cos(angle) * by)

    private fun at(
        path: List<AnnotationPoint>,
        lengths: DoubleArray,
        along: Double,
    ): AnnotationPoint {
        val index = segment(lengths, along)
        val span = lengths[index] - lengths[index - 1]
        val t = if (span == 0.0) 0.0 else (along - lengths[index - 1]) / span
        val from = path[index - 1]
        val to = path[index]
        return AnnotationPoint(from.x + (to.x - from.x) * t, from.y + (to.y - from.y) * t)
    }

    private fun direction(
        path: List<AnnotationPoint>,
        lengths: DoubleArray,
        along: Double,
    ): Double {
        val reach = lengths.last() / STEPS
        val from = at(path, lengths, max(0.0, along - reach))
        val to = at(path, lengths, min(lengths.last(), along + reach))
        return atan2(to.y - from.y, to.x - from.x)
    }

    private fun segment(lengths: DoubleArray, along: Double): Int {
        for (index in 1 until lengths.size) if (lengths[index] >= along) return index
        return lengths.lastIndex
    }
}

data class BoxHandle(val x: Int, val y: Int) {
    companion object {
        val CORNERS = listOf(BoxHandle(-1, -1), BoxHandle(1, -1), BoxHandle(1, 1), BoxHandle(-1, 1))
        val EDGES = listOf(BoxHandle(0, -1), BoxHandle(1, 0), BoxHandle(0, 1), BoxHandle(-1, 0))
    }
}

// Where a diagonal leaves a circle, so the handle of a round mark sits on its edge.
private val ON_THE_RING = sqrt(0.5)

fun Annotation.handle(handle: BoxHandle): AnnotationPoint {
    val box = bounds
    val middle = box.centre
    val reach = if (type.round) ON_THE_RING else 1.0
    return AnnotationPoint(
            middle.x + handle.x * box.width / 2 * reach,
            middle.y + handle.y * box.height / 2 * reach,
        )
        .turned(middle, rotation)
}

fun Annotation.resized(handle: BoxHandle, point: AnnotationPoint, minimum: Double): Annotation {
    val box = bounds
    val middle = box.centre
    val local = point.turned(middle, -rotation)
    var left = box.x
    var top = box.y
    var right = box.right
    var bottom = box.bottom
    if (handle.x < 0) left = min(local.x, right - minimum)
    if (handle.x > 0) right = max(local.x, left + minimum)
    if (handle.y < 0) top = min(local.y, bottom - minimum)
    if (handle.y > 0) bottom = max(local.y, top + minimum)
    if (type.round) {
        val across = if (handle.x < 0) box.right - local.x else local.x - box.x
        val down = if (handle.y < 0) box.bottom - local.y else local.y - box.y
        val side = max(minimum, max(across, down) * 2 / (1 + ON_THE_RING))
        if (handle.x < 0) left = right - side else right = left + side
        if (handle.y < 0) top = bottom - side else bottom = top + side
    }
    val moved = AnnotationPoint((left + right) / 2, (top + bottom) / 2).turned(middle, rotation)
    val width = right - left
    val height = bottom - top
    return copy(x = moved.x - width / 2, y = moved.y - height / 2, width = width, height = height)
}

fun Annotation.transformed(
    around: AnnotationPoint,
    scale: Double,
    degrees: Double,
    minimum: Double,
): Annotation {
    fun place(point: AnnotationPoint): AnnotationPoint =
        AnnotationPoint(
                around.x + (point.x - around.x) * scale,
                around.y + (point.y - around.y) * scale,
            )
            .turned(around, degrees)
    if (type.linear) {
        val from = place(start)
        val to = place(end)
        return copy(
            x = from.x,
            y = from.y,
            width = to.x - from.x,
            height = to.y - from.y,
            bend = bend?.let(::place),
        )
    }
    if (type == AnnotationType.DRAW) return copy(points = points.map(::place))
    val middle = place(centre)
    val box = bounds
    val factor = max(scale, minimum / max(1.0, min(box.width, box.height)))
    val width = box.width * factor
    val height = box.height * factor
    val scalesInk = type == AnnotationType.TEXT || type == AnnotationType.STEP
    return copy(
        x = middle.x - width / 2,
        y = middle.y - height / 2,
        width = width,
        height = height,
        strokeWidth = if (scalesInk) strokeWidth * factor else strokeWidth,
        rotation = if (type.turns) uprighted(rotation + degrees) else rotation,
    )
}

fun uprighted(degrees: Double): Double {
    val turned = ((degrees % 360) + 540) % 360 - 180
    val nearest = round(turned / 45) * 45
    return if (abs(turned - nearest) <= UPRIGHT) nearest else turned
}

const val UPRIGHT = 4.0

fun straightened(start: AnnotationPoint, end: AnnotationPoint): AnnotationPoint {
    val length = start.distance(end)
    if (length == 0.0) return end
    val degrees = atan2(end.y - start.y, end.x - start.x) * 180 / PI
    val nearest = round(degrees / 45) * 45
    if (abs(degrees - nearest) > UPRIGHT) return end
    return AnnotationPoint(start.x + length, start.y).turned(start, nearest)
}

private const val ELLIPSE_STEPS = 48

fun ScreenshotRect.recropped(
    handle: BoxHandle,
    point: AnnotationPoint,
    ratio: Double?,
    within: ScreenshotRect,
    minimum: Double,
): ScreenshotRect {
    if (ratio == null) {
        val narrow = min(minimum, width)
        val short = min(minimum, height)
        val left = if (handle.x < 0) point.x.coerceIn(within.x, right - narrow) else x
        val top = if (handle.y < 0) point.y.coerceIn(within.y, bottom - short) else y
        val far = if (handle.x > 0) point.x.coerceIn(x + narrow, within.right) else right
        val low = if (handle.y > 0) point.y.coerceIn(y + short, within.bottom) else bottom
        return ScreenshotRect(left, top, far - left, low - top)
    }
    val anchor =
        AnnotationPoint(
            if (handle.x > 0) x else if (handle.x < 0) right else centre.x,
            if (handle.y > 0) y else if (handle.y < 0) bottom else centre.y,
        )
    val across = abs(point.x - anchor.x)
    val down = abs(point.y - anchor.y) * ratio
    val wanted = if (handle.x == 0) down else if (handle.y == 0) across else max(across, down)
    fun room(direction: Int, at: Double, from: Double, to: Double): Double =
        if (direction > 0) to - at
        else if (direction < 0) at - from else 2 * min(at - from, to - at)
    val most =
        min(
            room(handle.x, anchor.x, within.x, within.right),
            room(handle.y, anchor.y, within.y, within.bottom) * ratio,
        )
    val least = min(most, max(minimum, minimum * ratio))
    val width = wanted.coerceIn(least, most)
    val height = width / ratio
    return ScreenshotRect(
        if (handle.x > 0) anchor.x
        else if (handle.x < 0) anchor.x - width else anchor.x - width / 2,
        if (handle.y > 0) anchor.y
        else if (handle.y < 0) anchor.y - height else anchor.y - height / 2,
        width,
        height,
    )
}

fun ScreenshotRect.fitted(ratio: Double): ScreenshotRect {
    val wide = min(width, height * ratio)
    val tall = wide / ratio
    return ScreenshotRect(centre.x - wide / 2, centre.y - tall / 2, wide, tall)
}

fun ScreenshotRect.shifted(dx: Double, dy: Double, within: ScreenshotRect): ScreenshotRect =
    copy(
        x = (x + dx).coerceIn(within.x, max(within.x, within.right - width)),
        y = (y + dy).coerceIn(within.y, max(within.y, within.bottom - height)),
    )
