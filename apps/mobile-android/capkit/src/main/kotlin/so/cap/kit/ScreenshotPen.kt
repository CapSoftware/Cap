package so.cap.kit

import kotlin.math.PI
import kotlin.math.abs
import kotlin.math.hypot
import kotlin.math.max
import kotlin.math.min
import kotlin.math.sqrt

object Pen {
    private const val PASSES = 3
    private const val KEPT = 0.22

    fun smoothed(points: List<AnnotationPoint>, unit: Double): List<AnnotationPoint> {
        if (points.size < 3) return points
        val spaced = mutableListOf(points.first())
        for (point in points) if (point.distance(spaced.last()) >= unit * 0.8) spaced += point
        if (spaced.last() != points.last()) spaced += points.last()
        var line: List<AnnotationPoint> = spaced
        repeat(PASSES) { line = averaged(line) }
        return thinned(line, unit * KEPT)
    }

    private fun averaged(line: List<AnnotationPoint>): List<AnnotationPoint> =
        line.mapIndexed { index, point ->
            if (index == 0 || index == line.lastIndex) point
            else {
                val before = line[index - 1]
                val after = line[index + 1]
                AnnotationPoint(
                    (before.x + 2 * point.x + after.x) / 4,
                    (before.y + 2 * point.y + after.y) / 4,
                )
            }
        }

    fun thinned(line: List<AnnotationPoint>, tolerance: Double): List<AnnotationPoint> {
        if (line.size < 3) return line
        val keep = BooleanArray(line.size)
        keep[0] = true
        keep[line.lastIndex] = true
        val spans = ArrayDeque(listOf(0 to line.lastIndex))
        while (spans.isNotEmpty()) {
            val (from, to) = spans.removeLast()
            var farthest = -1
            var distance = tolerance
            for (index in from + 1 until to) {
                val off = distanceToPath(line[index], listOf(line[from], line[to]))
                if (off > distance) {
                    distance = off
                    farthest = index
                }
            }
            if (farthest < 0) continue
            keep[farthest] = true
            spans += from to farthest
            spans += farthest to to
        }
        return line.filterIndexed { index, _ -> keep[index] }
    }

    fun tidied(drawing: Annotation, unit: Double): Annotation? {
        val points = drawing.points
        if (points.size < 3) return null
        val length = points.zipWithNext { a, b -> a.distance(b) }.sum()
        val chord = points.first().distance(points.last())
        if (chord >= MIN_LINE * unit) {
            val off = points.maxOf { distanceToPath(it, listOf(points.first(), points.last())) }
            if (off <= chord * LINE_ERROR && length <= chord * 1.08) return line(drawing)
        }
        if (chord > length * CLOSED) return null
        val box = drawing.bounds
        if (min(box.width, box.height) < MIN_SHAPE * unit) return null
        val round = abs(length / perimeter(box) - 1)
        val square = abs(length / (2 * (box.width + box.height)) - 1)
        val roundError = if (round < TURN) ellipseError(points, box) else 1.0
        val squareError = if (square < TURN) rectangleError(points, box) else 1.0
        val shape =
            when {
                roundError <= ROUND_ERROR && roundError <= squareError * 1.6 ->
                    AnnotationType.CIRCLE
                squareError <= SQUARE_ERROR -> AnnotationType.RECTANGLE
                else -> return null
            }
        val even = abs(box.width - box.height) <= EVEN * max(box.width, box.height)
        val side = (box.width + box.height) / 2
        val width = if (even) side else box.width
        val height = if (even) side else box.height
        return drawing.copy(
            type = shape,
            x = box.centre.x - width / 2,
            y = box.centre.y - height / 2,
            width = width,
            height = height,
            points = emptyList(),
        )
    }

    private fun line(drawing: Annotation): Annotation {
        val from = drawing.points.first()
        val to = straightened(from, drawing.points.last())
        return drawing.copy(
            type = AnnotationType.LINE,
            x = from.x,
            y = from.y,
            width = to.x - from.x,
            height = to.y - from.y,
            points = emptyList(),
        )
    }

    private fun perimeter(box: ScreenshotRect): Double {
        val a = box.width / 2
        val b = box.height / 2
        return PI * (3 * (a + b) - sqrt((3 * a + b) * (a + 3 * b)))
    }

    private fun ellipseError(points: List<AnnotationPoint>, box: ScreenshotRect): Double =
        points
            .map {
                abs(
                    hypot(
                        (it.x - box.centre.x) / (box.width / 2),
                        (it.y - box.centre.y) / (box.height / 2),
                    ) - 1
                )
            }
            .average()

    private fun rectangleError(points: List<AnnotationPoint>, box: ScreenshotRect): Double {
        val size = min(box.width, box.height)
        val corners =
            listOf(
                AnnotationPoint(box.x, box.y),
                AnnotationPoint(box.right, box.y),
                AnnotationPoint(box.right, box.bottom),
                AnnotationPoint(box.x, box.bottom),
            )
        if (corners.any { distanceToPath(it, points) > CORNER * size }) return 1.0
        return points
            .map {
                minOf(
                    abs(it.x - box.x),
                    abs(box.right - it.x),
                    abs(it.y - box.y),
                    abs(box.bottom - it.y),
                ) / size
            }
            .average()
    }

    private const val MIN_LINE = 70.0
    private const val MIN_SHAPE = 34.0
    private const val LINE_ERROR = 0.035
    private const val CLOSED = 0.16
    private const val TURN = 0.22
    private const val ROUND_ERROR = 0.075
    private const val SQUARE_ERROR = 0.05
    private const val CORNER = 0.16
    private const val EVEN = 0.09
}

data class SnapLines(val vertical: List<Double>, val horizontal: List<Double>) {
    operator fun plus(other: SnapLines): SnapLines =
        SnapLines(vertical + other.vertical, horizontal + other.horizontal)

    companion object {
        val NONE = SnapLines(emptyList(), emptyList())

        fun of(boxes: List<ScreenshotRect>): SnapLines =
            SnapLines(
                boxes.flatMap { listOf(it.x, it.centre.x, it.right) },
                boxes.flatMap { listOf(it.y, it.centre.y, it.bottom) },
            )
    }
}

data class Snap(val dx: Double, val dy: Double, val x: Double?, val y: Double?) {
    fun apply(point: AnnotationPoint): AnnotationPoint = AnnotationPoint(point.x + dx, point.y + dy)

    companion object {
        val NONE = Snap(0.0, 0.0, null, null)
    }
}

fun SnapLines.near(point: AnnotationPoint, reach: Double): Snap {
    val x = vertical.closest(listOf(point.x), reach)
    val y = horizontal.closest(listOf(point.y), reach)
    return Snap(x?.first ?: 0.0, y?.first ?: 0.0, x?.second, y?.second)
}

fun SnapLines.near(box: ScreenshotRect, reach: Double): Snap {
    val x = vertical.closest(listOf(box.x, box.centre.x, box.right), reach)
    val y = horizontal.closest(listOf(box.y, box.centre.y, box.bottom), reach)
    return Snap(x?.first ?: 0.0, y?.first ?: 0.0, x?.second, y?.second)
}

private fun List<Double>.closest(from: List<Double>, reach: Double): Pair<Double, Double>? {
    var best: Pair<Double, Double>? = null
    for (line in this) for (value in from) {
        val delta = line - value
        if (abs(delta) <= reach && (best == null || abs(delta) < abs(best.first))) {
            best = delta to line
        }
    }
    return best
}
