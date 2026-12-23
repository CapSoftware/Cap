package so.cap.kit

import kotlin.math.PI
import kotlin.math.abs
import kotlin.math.atan2
import kotlin.math.cos
import kotlin.math.hypot
import kotlin.math.max
import kotlin.math.min
import kotlin.math.round
import kotlin.math.sign
import kotlin.math.sin

enum class InkForm {
    LINE,
    ARROW,
    CIRCLE,
    BOX,
}

/**
 * A drawn line and the tidy one it settles into. `at(0)` is the hand's, `at(1)` is the tidy one.
 */
class TidyInk(val form: InkForm, private val drawn: InkLine, private val tidy: InkLine) {
    fun at(share: Float): InkLine {
        val line = InkLine(tidy.size)
        for (index in 0 until tidy.size) {
            line.add(
                mix(drawn.x(index), tidy.x(index), share),
                mix(drawn.y(index), tidy.y(index), share),
                mix(drawn.width(index), tidy.width(index), share),
            )
        }
        return line
    }

    fun head(share: Float, density: Float): List<InkLine> {
        if (form != InkForm.ARROW || share <= 0f) return emptyList()
        val line = at(share)
        val last = line.size - 1
        val from = max(0, last - line.size / 4)
        val back = atan2(line.y(from) - line.y(last), line.x(from) - line.x(last))
        val reach = min(HEAD * density, line.length() * 0.45f) * share.coerceAtMost(1.1f)
        val width = line.width(last)
        return listOf(-SPREAD, SPREAD).map { turn ->
            InkLine(2).apply {
                add(line.x(last), line.y(last), width)
                add(
                    line.x(last) + cos(back + turn) * reach,
                    line.y(last) + sin(back + turn) * reach,
                    width,
                )
            }
        }
    }

    private companion object {
        const val HEAD = 22f
        const val SPREAD = 0.56f
    }
}

object InkShapes {
    fun arrow(line: InkLine, width: Float, density: Float): TidyInk? =
        if (reach(line) < SMALLEST * density) null else straight(InkForm.ARROW, line, width)

    fun shape(line: InkLine, width: Float, density: Float): TidyInk? {
        if (line.length() < SMALLEST * density) return null
        val loop =
            closed(line)
                ?: return if (isStraight(line)) straight(InkForm.LINE, line, width) else null
        val even = loop.evenly(POINTS)
        val left = (0 until even.size).minOf(even::x)
        val right = (0 until even.size).maxOf(even::x)
        val top = (0 until even.size).minOf(even::y)
        val bottom = (0 until even.size).maxOf(even::y)
        var halfWidth = (right - left) / 2
        var halfHeight = (bottom - top) / 2
        if (min(halfWidth, halfHeight) < SMALLEST * density / 3) return null
        val area = area(even)
        val filled = abs(area) / (4 * halfWidth * halfHeight)
        if (filled < LEAST_FILLED) return null
        val aspect = halfWidth / halfHeight
        if (aspect in NEARLY_EQUAL..1 / NEARLY_EQUAL) {
            halfWidth = (halfWidth + halfHeight) / 2
            halfHeight = halfWidth
        }
        val centreX = (left + right) / 2
        val centreY = (top + bottom) / 2
        val form = if (filled > BOX_FILLED) InkForm.BOX else InkForm.CIRCLE
        val ideal =
            if (form == InkForm.CIRCLE) ellipse(centreX, centreY, halfWidth, halfHeight)
            else box(centreX, centreY, halfWidth, halfHeight, CORNER * density)
        return TidyInk(form, even, aligned(ideal, even, area.sign.toInt(), width))
    }

    fun marker(line: InkLine, width: Float, density: Float): TidyInk? =
        if (reach(line) < SMALLEST * density || !isStraight(line)) null
        else straight(InkForm.LINE, line, width)

    private fun straight(form: InkForm, line: InkLine, width: Float): TidyInk {
        val even = line.evenly(POINTS)
        val startX = line.x(0)
        val startY = line.y(0)
        val length = reach(line)
        val angle =
            atan2(line.y(line.size - 1) - startY, line.x(line.size - 1) - startX).let { drawn ->
                val eighth = (PI / 4).toFloat()
                val nearest = round(drawn / eighth) * eighth
                if (abs(drawn - nearest) < SNAP) nearest else drawn
            }
        val tidy = InkLine(POINTS)
        for (index in 0 until POINTS) {
            val along = length * index / (POINTS - 1)
            tidy.add(startX + cos(angle) * along, startY + sin(angle) * along, width)
        }
        return TidyInk(form, even, tidy)
    }

    private fun reach(line: InkLine): Float =
        if (line.size < 2) 0f
        else hypot(line.x(line.size - 1) - line.x(0), line.y(line.size - 1) - line.y(0))

    private fun isStraight(line: InkLine): Boolean {
        val length = reach(line)
        if (length <= 0f) return false
        val acrossX = -(line.y(line.size - 1) - line.y(0)) / length
        val acrossY = (line.x(line.size - 1) - line.x(0)) / length
        val away =
            (0 until line.size).maxOf {
                abs((line.x(it) - line.x(0)) * acrossX + (line.y(it) - line.y(0)) * acrossY)
            }
        return away < length * STRAIGHT && line.length() < length * 1.2f
    }

    private fun closed(line: InkLine): InkLine? {
        val even = line.evenly(POINTS)
        val length = line.length()
        val from = POINTS * 6 / 10
        val nearest =
            (from until POINTS).minBy {
                hypot(even.x(it) - even.x(0), even.y(it) - even.y(0))
            }
        val open = hypot(even.x(nearest) - even.x(0), even.y(nearest) - even.y(0))
        if (open > length * OPEN) return null
        val loop = InkLine(nearest + 1)
        for (index in 0..nearest) loop.add(even.x(index), even.y(index), even.width(index))
        return loop
    }

    private fun area(line: InkLine): Float {
        var twice = 0f
        for (index in 0 until line.size) {
            val next = (index + 1) % line.size
            twice += line.x(index) * line.y(next) - line.x(next) * line.y(index)
        }
        return twice / 2
    }

    private fun ellipse(x: Float, y: Float, halfWidth: Float, halfHeight: Float): InkLine {
        val line = InkLine(POINTS + 1)
        for (step in 0..POINTS) {
            val angle = (2 * PI * step / POINTS).toFloat()
            line.add(x + cos(angle) * halfWidth, y + sin(angle) * halfHeight, 0f)
        }
        return line
    }

    private fun box(
        x: Float,
        y: Float,
        halfWidth: Float,
        halfHeight: Float,
        corner: Float,
    ): InkLine {
        val radius = min(corner, min(halfWidth, halfHeight) / 2)
        val line = InkLine(CORNER_STEPS * 4 + 8)
        val quarter = (PI / 2).toFloat()
        for (index in 0 until 4) {
            val start = index * quarter
            val centreX = x + (if (index == 0 || index == 3) 1 else -1) * (halfWidth - radius)
            val centreY = y + (if (index < 2) 1 else -1) * (halfHeight - radius)
            for (step in 0..CORNER_STEPS) {
                val angle = start + quarter * step / CORNER_STEPS
                line.add(centreX + cos(angle) * radius, centreY + sin(angle) * radius, 0f)
            }
        }
        line.add(line.x(0), line.y(0), 0f)
        return line
    }

    private fun aligned(ideal: InkLine, drawn: InkLine, direction: Int, width: Float): InkLine {
        val round = ideal.evenly(POINTS)
        val lap = POINTS - 1
        val start =
            (0 until lap).minBy {
                hypot(round.x(it) - drawn.x(0), round.y(it) - drawn.y(0))
            }
        val line = InkLine(POINTS)
        for (index in 0 until POINTS) {
            val at = Math.floorMod(start + index * direction, lap)
            line.add(round.x(at), round.y(at), width)
        }
        return line
    }

    private const val POINTS = 160
    private const val SMALLEST = 24f
    private const val CORNER = 8f
    private const val CORNER_STEPS = 8
    private const val OPEN = 0.16f
    private const val STRAIGHT = 0.07f
    private const val BOX_FILLED = 0.87f
    private const val LEAST_FILLED = 0.62f
    private const val NEARLY_EQUAL = 0.86f
    private const val SNAP = 0.07f
}
