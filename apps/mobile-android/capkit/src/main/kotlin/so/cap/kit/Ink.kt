package so.cap.kit

import kotlin.math.PI
import kotlin.math.atan2
import kotlin.math.cos
import kotlin.math.hypot
import kotlin.math.max
import kotlin.math.min
import kotlin.math.pow
import kotlin.math.roundToInt
import kotlin.math.sin

enum class InkTool {
    PEN,
    ARROW,
    SHAPE,
    MARKER,
    SPOTLIGHT,
}

enum class InkColour(val argb: Int) {
    BLUE(0xFF2F78F6.toInt()),
    ORANGE(0xFFF0500F.toInt()),
    GREEN(0xFF0C9A55.toInt()),
    VIOLET(0xFFA04BF5.toInt());

    fun contrast(background: Int): Double {
        val lighter = max(luminance(argb), luminance(background))
        val darker = min(luminance(argb), luminance(background))
        return (lighter + 0.05) / (darker + 0.05)
    }

    private fun luminance(colour: Int): Double {
        fun channel(shift: Int): Double {
            val value = ((colour shr shift) and 0xff) / 255.0
            return if (value <= 0.04045) value / 12.92 else ((value + 0.055) / 1.055).pow(2.4)
        }
        return 0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0)
    }
}

data class InkChoice(
    val tool: InkTool = InkTool.PEN,
    val colour: InkColour = InkColour.BLUE,
    val fades: Boolean = true,
)

class InkLine(capacity: Int = 64) {
    private var values = FloatArray(capacity * STRIDE)

    var size = 0
        private set

    fun x(index: Int): Float = values[index * STRIDE]

    fun y(index: Int): Float = values[index * STRIDE + 1]

    fun width(index: Int): Float = values[index * STRIDE + 2]

    fun add(x: Float, y: Float, width: Float) {
        if ((size + 1) * STRIDE > values.size) values = values.copyOf(values.size * 2)
        val at = size * STRIDE
        values[at] = x
        values[at + 1] = y
        values[at + 2] = width
        size++
    }

    fun setWidth(index: Int, width: Float) {
        values[index * STRIDE + 2] = width
    }

    fun length(): Float {
        var total = 0f
        for (index in 1 until size) {
            total += hypot(x(index) - x(index - 1), y(index) - y(index - 1))
        }
        return total
    }

    fun evenly(count: Int): InkLine {
        val even = InkLine(count)
        if (size == 0) return even
        val spacing = length() / (count - 1)
        even.add(x(0), y(0), width(0))
        var walked = 0f
        var index = 1
        while (even.size < count - 1 && index < size) {
            val step = hypot(x(index) - x(index - 1), y(index) - y(index - 1))
            val wanted = spacing * even.size
            if (step > 0f && walked + step >= wanted) {
                val share = (wanted - walked) / step
                even.add(
                    mix(x(index - 1), x(index), share),
                    mix(y(index - 1), y(index), share),
                    mix(width(index - 1), width(index), share),
                )
            } else {
                walked += step
                index++
            }
        }
        while (even.size < count) even.add(x(size - 1), y(size - 1), width(size - 1))
        return even
    }

    private companion object {
        const val STRIDE = 3
    }
}

internal fun mix(from: Float, to: Float, share: Float): Float = from + (to - from) * share

// Raw touches become a quadratic B-spline through their midpoints, so a point that has been handed
// out never moves again and can go straight to a front buffer.
class InkPen(private val width: Float, private val density: Float, private val even: Boolean) {
    val line = InkLine(256)
    private var lastX = 0f
    private var lastY = 0f
    private var lastMillis = 0L
    private var middleX = 0f
    private var middleY = 0f
    private var middleWidth = 0f
    private var speed = 0f
    private var travelled = 0f
    private var touches = 0

    fun begin(x: Float, y: Float, millis: Long) {
        lastX = x
        lastY = y
        lastMillis = millis
        middleX = x
        middleY = y
        middleWidth = if (even) width else width * START
        line.add(x, y, middleWidth)
        touches = 1
    }

    fun move(x: Float, y: Float, millis: Long): Int {
        val first = line.size
        val step = hypot(x - lastX, y - lastY)
        if (step < NEAR * density) return first
        travelled += step
        val elapsed = max(1L, millis - lastMillis)
        val now = step / density / elapsed
        speed += (now - speed) * SPEED_SHARE
        val midX = (lastX + x) / 2
        val midY = (lastY + y) / 2
        val nextWidth = if (even) width else mix(middleWidth, tapered(), WIDTH_SHARE)
        curve(midX, midY, nextWidth)
        lastX = x
        lastY = y
        lastMillis = millis
        middleX = midX
        middleY = midY
        middleWidth = nextWidth
        touches++
        return first
    }

    fun lift(): InkLine {
        if (touches > 1) {
            curve(lastX, lastY, middleWidth)
            if (!even) thinOut()
        } else if (!even) {
            line.setWidth(0, width * DOT)
        }
        return line
    }

    private fun tapered(): Float {
        val started = (travelled / (RUN_IN * density)).coerceIn(START, 1f)
        val quick = ((speed - SLOW) / (FAST - SLOW)).coerceIn(0f, 1f)
        return width * started * mix(HEAVY, LIGHT, quick)
    }

    private fun curve(toX: Float, toY: Float, toWidth: Float) {
        val reach = hypot(lastX - middleX, lastY - middleY) + hypot(toX - lastX, toY - lastY)
        val steps = max(1, (reach / (SAMPLE * density)).roundToInt())
        for (step in 1..steps) {
            val t = step.toFloat() / steps
            val from = (1 - t) * (1 - t)
            val through = 2 * (1 - t) * t
            val to = t * t
            line.add(
                from * middleX + through * lastX + to * toX,
                from * middleY + through * lastY + to * toY,
                mix(middleWidth, toWidth, t),
            )
        }
    }

    private fun thinOut() {
        val reach = min(RUN_OUT * density, line.length() / 3)
        if (reach <= 0f) return
        var left = 0f
        var index = line.size - 1
        while (index > 0 && left < reach) {
            line.setWidth(index, line.width(index) * mix(END, 1f, left / reach))
            left += hypot(line.x(index) - line.x(index - 1), line.y(index) - line.y(index - 1))
            index--
        }
    }

    private companion object {
        const val NEAR = 0.6f
        const val SAMPLE = 1.6f
        const val START = 0.45f
        const val END = 0.35f
        const val DOT = 1.5f
        const val HEAVY = 1.15f
        const val LIGHT = 0.5f
        const val SLOW = 0.15f
        const val FAST = 2.4f
        const val RUN_IN = 10f
        const val RUN_OUT = 22f
        const val SPEED_SHARE = 0.25f
        const val WIDTH_SHARE = 0.35f
    }
}

object InkOutline {
    fun of(line: InkLine, grow: Float = 0f): List<FloatArray> {
        if (line.size == 0) return emptyList()
        if (line.size == 1 || line.length() < 0.01f) {
            return listOf(circle(line.x(0), line.y(0), line.width(0) / 2 + grow))
        }
        val contours = ArrayList<FloatArray>()
        val left = FloatArray(line.size * 2)
        val right = FloatArray(line.size * 2)
        var before = heading(line, 0, 1)
        for (index in 0 until line.size) {
            val after = if (index < line.size - 1) heading(line, index, index + 1) else before
            val turn = wrapped(after - before)
            val radius = line.width(index) / 2 + grow
            if (turn > SHARP || turn < -SHARP) {
                contours += circle(line.x(index), line.y(index), radius)
            }
            val heading = before + turn / 2
            val alongX = cos(heading)
            val alongY = sin(heading)
            left[index * 2] = line.x(index) + alongY * radius
            left[index * 2 + 1] = line.y(index) - alongX * radius
            right[index * 2] = line.x(index) - alongY * radius
            right[index * 2 + 1] = line.y(index) + alongX * radius
            before = after
        }
        val last = line.size - 1
        val edge = FloatArray((line.size + CAP - 1) * 4)
        var at = 0
        for (index in 0..last) {
            edge[at++] = left[index * 2]
            edge[at++] = left[index * 2 + 1]
        }
        at = cap(edge, at, line, last, heading(line, last - 1, last) - HALF_PI, grow)
        for (index in last downTo 0) {
            edge[at++] = right[index * 2]
            edge[at++] = right[index * 2 + 1]
        }
        cap(edge, at, line, 0, heading(line, 0, 1) + HALF_PI, grow)
        contours += edge
        return contours
    }

    private fun cap(
        edge: FloatArray,
        from: Int,
        line: InkLine,
        index: Int,
        start: Float,
        grow: Float,
    ): Int {
        var at = from
        val radius = line.width(index) / 2 + grow
        for (step in 1 until CAP) {
            val angle = start + (PI * step / CAP).toFloat()
            edge[at++] = line.x(index) + cos(angle) * radius
            edge[at++] = line.y(index) + sin(angle) * radius
        }
        return at
    }

    private fun circle(x: Float, y: Float, radius: Float): FloatArray {
        val points = FloatArray(ROUND * 2)
        for (step in 0 until ROUND) {
            val angle = (2 * PI * step / ROUND).toFloat()
            points[step * 2] = x + cos(angle) * radius
            points[step * 2 + 1] = y + sin(angle) * radius
        }
        return points
    }

    private fun heading(line: InkLine, from: Int, to: Int): Float =
        atan2(line.y(to) - line.y(from), line.x(to) - line.x(from))

    private fun wrapped(angle: Float): Float {
        var turned = angle
        while (turned > PI) turned -= (2 * PI).toFloat()
        while (turned < -PI) turned += (2 * PI).toFloat()
        return turned
    }

    private const val CAP = 10
    private const val ROUND = 28
    private const val SHARP = 0.7f
    private const val HALF_PI = (PI / 2).toFloat()
}
