package so.cap.kit

import kotlin.math.abs
import kotlin.math.max
import kotlin.math.min
import kotlin.math.roundToInt
import kotlin.math.sign
import kotlin.math.sqrt

/**
 * Finds a hidden thing while the page it is on opens or closes. For a few frames it is the same
 * shape at nearly the same place, however faint, or the whole page slides sideways with it.
 */
internal class HideFading(private val seen: LumaFrame, private val box: HideBox) {
    private val left = (box.x * seen.width).roundToInt().coerceIn(0, seen.width - 1)
    private val top = (box.y * seen.height).roundToInt().coerceIn(0, seen.height - 1)
    private val right = (box.right * seen.width).roundToInt().coerceIn(left + 1, seen.width)
    private val bottom = (box.bottom * seen.height).roundToInt().coerceIn(top + 1, seen.height)
    private val step = max(1, sqrt((right - left) * (bottom - top) / SAMPLES).toInt())
    private val shape = values(seen, 0, 0)
    private val contrast = shape?.let(::spread) ?: 0.0
    private var dx = 0
    private var dy = 0
    private var leaving = 0
    private var lastSlid = 0.0

    /**
     * What to cover in [frame] for as long as it may still show, or null once it doesn't. [held] is
     * where it would be had it not gone. [sure] asks for a close match, where something may only
     * have slid over part of it.
     */
    fun cover(frame: LumaFrame, held: HideBox, sure: Boolean): HideBox? {
        if (frame.width != seen.width || frame.height != seen.height) return null
        if (abs(frame.time - seen.time) > LONGEST) return null
        val faint = find(frame, sure)
        if (sure) return faint?.union(held)
        val shift = slid(frame)
        if (shift != null) {
            leaving = shift.sign
            lastSlid = frame.time
            val moved = box.x + shift.toDouble() / seen.width
            val slack = EXACT / seen.width
            return box.union(faint ?: box)
                .union(box.copy(x = moved - slack, width = box.width + 2 * slack))
        }
        if (faint != null) return faint.union(held)
        // The next frames of a quick slide can have too little of the page left to know it by.
        if (leaving == 0 || abs(frame.time - lastSlid) > LEAVING) return null
        val edge = if (leaving < 0) 0.0 else 1.0
        return HideBox.of(min(box.x, edge), box.y, max(box.right, edge), box.bottom)
    }

    private fun find(frame: LumaFrame, sure: Boolean): HideBox? {
        if (shape == null || contrast < SHAPELESS) return null
        var best = 0.0
        var x = dx
        var y = dy
        for (down in dy - REACH..dy + REACH) for (across in dx - REACH..dx + REACH) {
            val here = values(frame, across, down) ?: continue
            val spread = spread(here)
            if (spread < UNSEEN) continue
            var sum = 0.0
            for (index in here.indices) sum += here[index] * shape[index]
            val alike = sum / (here.size * spread * contrast)
            if (alike > best) {
                best = alike
                x = across
                y = down
            }
        }
        if (best < if (sure) SAME else ALIKE) return null
        dx = x
        dy = y
        return box.copy(
            x = box.x + x.toDouble() / seen.width,
            y = box.y + y.toDouble() / seen.height,
        )
    }

    /** How far the picture slid sideways at the height of the box, by its whole width. */
    private fun slid(frame: LumaFrame): Int? {
        val pad = max(4, (bottom - top) / 2)
        val from = max(0, top - pad)
        val to = min(seen.height, bottom + pad)
        val rows = (from until to step max(1, (to - from) / LINES)).toList()
        val width = seen.width
        var best = 0.0
        var shift = 0
        var still = 0.0
        val furthest = (width * (1 - LEAST_LEFT)).toInt()
        for (across in -(furthest / 2) * 2..furthest step 2) {
            var count = 0
            var sumA = 0.0
            var sumB = 0.0
            var squareA = 0.0
            var squareB = 0.0
            var both = 0.0
            for (row in rows) {
                val line = row * width
                for (column in max(0, across) until min(width, width + across) step 2) {
                    val a = (seen.luma[line + column - across].toInt() and 0xFF).toDouble()
                    val b = (frame.luma[line + column].toInt() and 0xFF).toDouble()
                    count++
                    sumA += a
                    sumB += b
                    squareA += a * a
                    squareB += b * b
                    both += a * b
                }
            }
            val spreadA = sqrt(max(0.0, squareA / count - sumA * sumA / count / count))
            val spreadB = sqrt(max(0.0, squareB / count - sumB * sumB / count / count))
            if (spreadA < SHAPELESS || spreadB < UNSEEN) continue
            val alike = (both / count - sumA * sumB / count / count) / (spreadA * spreadB)
            if (across == 0) still = alike
            val enough = if (width - abs(across) < width * HALF) SAME else SLID
            if (alike >= enough && alike > best) {
                best = alike
                shift = across
            }
        }
        return shift.takeIf { abs(it) > 2 && best >= still + CLEARLY }
    }

    /** What is in the box moved by ([across], [down]), less its average. Null off the picture. */
    private fun values(frame: LumaFrame, across: Int, down: Int): DoubleArray? {
        if (min(left + across, top + down) < 0) return null
        if (right + across > frame.width || bottom + down > frame.height) return null
        val columns = (right - left + step - 1) / step
        val rows = (bottom - top + step - 1) / step
        val result = DoubleArray(columns * rows)
        var sum = 0.0
        for (row in 0 until rows) {
            val line = (top + down + row * step) * frame.width + left + across
            for (column in 0 until columns) {
                val value = (frame.luma[line + column * step].toInt() and 0xFF).toDouble()
                result[row * columns + column] = value
                sum += value
            }
        }
        val mean = sum / result.size
        for (index in result.indices) result[index] -= mean
        return result
    }

    private fun spread(values: DoubleArray): Double = sqrt(values.sumOf { it * it } / values.size)

    private companion object {
        const val SAMPLES = 1_200.0
        const val REACH = 6
        const val LONGEST = 1.0
        const val SHAPELESS = 4.0

        // Fainter than this it is lost in the noise of the recording, and to the eye.
        const val UNSEEN = 0.8
        const val ALIKE = 0.7
        const val SAME = 0.85
        const val SLID = 0.75
        const val CLEARLY = 0.05
        const val HALF = 0.5
        const val LINES = 12
        const val LEAST_LEFT = 0.12
        const val LEAVING = 0.3
        const val EXACT = 2.0
    }
}
