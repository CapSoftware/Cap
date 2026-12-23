package so.cap.kit

import kotlin.math.abs
import kotlin.math.max
import kotlin.math.min

/** Finds lines of text in a frame by their dense vertical strokes. It reads nothing. */
object TextLines {
    fun find(frame: LumaFrame): List<HideBox> {
        val width = frame.width
        val height = frame.height
        val short = min(width, height)
        val reach = max(2, (short * WORD_GAP).toInt())
        val ink = BooleanArray(width * height)
        for (row in 0 until height) {
            var last = -1
            for (column in 1 until width) {
                val index = row * width + column
                val step =
                    abs(
                        (frame.luma[index].toInt() and 0xFF) -
                            (frame.luma[index - 1].toInt() and 0xFF)
                    )
                if (step < STROKE) continue
                if (last >= 0 && column - last <= reach) ink.fill(true, row * width + last, index)
                ink[index] = true
                last = column
            }
        }
        val seen = BooleanArray(ink.size)
        val stack = IntArray(ink.size)
        val found = mutableListOf<HideBox>()
        for (start in ink.indices) {
            if (!ink[start] || seen[start]) continue
            var size = 0
            var count = 0
            var left = width
            var right = 0
            var top = height
            var bottom = 0
            stack[size++] = start
            seen[start] = true
            while (size > 0) {
                val index = stack[--size]
                count++
                val x = index % width
                val y = index / width
                left = min(left, x)
                right = max(right, x)
                top = min(top, y)
                bottom = max(bottom, y)
                fun visit(next: Int) {
                    if (ink[next] && !seen[next]) {
                        seen[next] = true
                        stack[size++] = next
                    }
                }
                if (x > 0) visit(index - 1)
                if (x < width - 1) visit(index + 1)
                if (y > 0) visit(index - width)
                if (y < height - 1) visit(index + width)
            }
            val w = right - left + 1
            val h = bottom - top + 1
            if (h < MIN_HEIGHT * short || h > MAX_HEIGHT * short || w < h) continue
            if (count < w * h * MIN_FILL) continue
            val pad = max(1.0, h * PAD)
            found +=
                HideBox.of(
                    max(0.0, (left - 1 - pad) / width),
                    max(0.0, (top - pad) / height),
                    min(1.0, (right + 1 + pad) / width),
                    min(1.0, (bottom + 1 + pad) / height),
                )
        }
        return found
    }

    private const val STROKE = 22
    private const val WORD_GAP = 0.035
    private const val MIN_HEIGHT = 0.012
    private const val MAX_HEIGHT = 0.16
    private const val MIN_FILL = 0.45
    private const val PAD = 0.3
}

/** Pulls a box's edges to the picture's own edges and to the text it was drawn around. */
object HideSnapping {
    fun snap(
        box: HideBox,
        lines: List<HideBox>,
        reachX: Double,
        reachY: Double,
        moving: Boolean = false,
    ): HideBox {
        val beside = lines.filter {
            it.y < box.bottom + reachY &&
                it.bottom > box.y - reachY &&
                it.x < box.right + reachX &&
                it.right > box.x - reachX
        }
        val left = nearest(box.x, beside.map { it.x } + 0.0, reachX)
        val right = nearest(box.right, beside.map { it.right } + 1.0, reachX)
        val top = nearest(box.y, beside.map { it.y } + 0.0, reachY)
        val bottom = nearest(box.bottom, beside.map { it.bottom } + 1.0, reachY)
        if (!moving)
            return HideBox.of(
                left ?: box.x,
                top ?: box.y,
                right ?: box.right,
                bottom ?: box.bottom,
            )
        return box.copy(
            x = box.x + shift(left?.minus(box.x), right?.minus(box.right)),
            y = box.y + shift(top?.minus(box.y), bottom?.minus(box.bottom)),
        )
    }

    /**
     * A box drawn too thin to be meant as one is a swipe along something: the line of text under it
     * if there is one, or at least a strip [thinnest] tall.
     */
    fun swiped(box: HideBox, lines: List<HideBox>, thinnest: Double): HideBox {
        if (box.height >= thinnest) return box
        val middle = (box.y + box.bottom) / 2
        val line =
            lines
                .filter { middle in it.y..it.bottom && it.x < box.right && it.right > box.x }
                .minByOrNull { it.height }
        if (line != null) return box.copy(y = line.y, height = line.height)
        return box.copy(y = middle - thinnest / 2, height = thinnest).inside()
    }

    /** The line of text under a finger, forgiving a near miss. */
    fun line(x: Double, y: Double, lines: List<HideBox>, slackY: Double): HideBox? =
        lines
            .filter {
                x in it.x - slackY..it.right + slackY && y in it.y - slackY..it.bottom + slackY
            }
            .minByOrNull { abs((it.y + it.bottom) / 2 - y) }

    private fun nearest(edge: Double, targets: List<Double>, reach: Double): Double? =
        targets.minByOrNull { abs(it - edge) }?.takeIf { abs(it - edge) <= reach }

    private fun shift(a: Double?, b: Double?): Double =
        listOfNotNull(a, b).minByOrNull { abs(it) } ?: 0.0
}
