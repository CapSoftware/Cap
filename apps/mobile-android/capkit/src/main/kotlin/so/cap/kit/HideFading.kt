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
        var best = 0.0
        var x = dx
        var y = dy
        for (down in dy - REACH..dy + REACH) for (across in dx - REACH..dx + REACH) {
            if (min(left + across, top + down) < 0) continue
            if (right + across > seen.width || bottom + down > seen.height) continue
            val alike = alike(frame, left, right, top, bottom, across, down, step, step)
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
        val every = max(1, (to - from) / LINES)
        val width = seen.width
        fun alike(across: Int) =
            alike(frame, max(0, -across), min(width, width - across), from, to, across, 0, 2, every)
        var best = 0.0
        var shift = 0
        val furthest = (width * (1 - LEAST_LEFT)).toInt()
        for (across in -(furthest / 2) * 2..furthest step 2) {
            val alike = alike(across)
            val enough = if (width - abs(across) < width * HALF) SAME else SLID
            if (alike >= enough && alike > best) {
                best = alike
                shift = across
            }
        }
        return shift.takeIf { abs(it) > 2 && best >= alike(0) + CLEARLY }
    }

    /**
     * How much a part of the picture as it was [seen] looks like what is ([across], [down]) from
     * there in [frame], however faint: 1 is the same shape, 0 is something else.
     */
    private fun alike(
        frame: LumaFrame,
        left: Int,
        right: Int,
        top: Int,
        bottom: Int,
        across: Int,
        down: Int,
        stepX: Int,
        stepY: Int,
    ): Double {
        val width = seen.width
        var count = 0
        var sumA = 0L
        var sumB = 0L
        var squareA = 0L
        var squareB = 0L
        var both = 0L
        for (row in top until bottom step stepY) {
            val line = row * width
            val there = line + down * width + across
            for (column in left until right step stepX) {
                val a = seen.luma[line + column].toInt() and 0xFF
                val b = frame.luma[there + column].toInt() and 0xFF
                count++
                sumA += a
                sumB += b
                squareA += a * a
                squareB += b * b
                both += a * b
            }
        }
        val n = count.toDouble()
        val spreadA = sqrt(max(0.0, squareA / n - sumA / n * (sumA / n)))
        val spreadB = sqrt(max(0.0, squareB / n - sumB / n * (sumB / n)))
        if (spreadA < SHAPELESS || spreadB < UNSEEN) return 0.0
        return (both / n - sumA / n * (sumB / n)) / (spreadA * spreadB)
    }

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
