package so.cap.kit

import kotlin.math.abs
import kotlin.math.ceil
import kotlin.math.floor
import kotlin.math.max
import kotlin.math.min
import kotlin.math.roundToInt

/** The part of the picture a hidden area may cover, as two heights in fractions of the picture. */
data class HideLimits(val above: Double, val below: Double) {
    companion object {
        val NONE = HideLimits(0.0, 1.0)

        /** Nothing of what is hidden shows. */
        val ALL = HideLimits(1.0, 0.0)
    }
}

/**
 * Finds where a header or a keyboard lies over the thing being hidden, so its cover can end there.
 *
 * A row is only left uncovered when it looks the same as it did in another frame, in which the
 * hidden thing was somewhere else. So it can't give away anything that frame doesn't show too.
 * Without that proof the row stays covered.
 */
class HideEdges(first: LumaFrame, private val box: HideBox) {
    private class Strip(
        val left: Int,
        val top: Int,
        val width: Int,
        val luma: ByteArray,
        val covered: BooleanArray,
        val foreign: BooleanArray,
    )

    private val frameWidth = first.width
    private val frameHeight = first.height
    private val originY = (box.y * frameHeight).roundToInt()
    private val look = strip(first, box)
    private val clean = arrayOfNulls<LumaFrame>(frameHeight)
    private val waiting = Array(frameHeight) { mutableListOf<Strip>() }
    private val strips = mutableListOf<Strip?>()
    private var kept = 0

    /** Takes the frames in the order they were followed, with where the box was found in each. */
    fun add(frame: LumaFrame, found: HideBox, state: HideTracker.State) {
        if (state == HideTracker.State.LOST || frame.height != frameHeight) {
            clean.fill(null)
            waiting.forEach { it.clear() }
            strips += null
            return
        }
        val top = floor(found.y * frameHeight).toInt()
        val bottom = ceil(found.bottom * frameHeight).toInt()
        for (row in 0 until frameHeight) {
            if (row in top - MARGIN until bottom + MARGIN) continue
            clean[row] = frame
            if (waiting[row].isEmpty()) continue
            for (strip in waiting[row]) strip.compare(row, frame)
            waiting[row].clear()
        }
        val sameSize = abs(found.width - box.width) < 1e-6 && abs(found.height - box.height) < 1e-6
        strips += if (sameSize) candidate(frame, found) else null
    }

    fun limits(): List<HideLimits> = strips.map { it?.limits() ?: HideLimits.NONE }

    private fun candidate(frame: LumaFrame, found: HideBox): Strip? {
        val strip = strip(frame, found)
        val rows = strip.covered.size
        val shift = (found.y * frameHeight).roundToInt() - originY
        var foreign = false
        for (row in 0 until rows) {
            if (matches(strip, row, strip.top + row - shift)) continue
            strip.foreign[row] = true
            foreign = true
        }
        if (!foreign) return null
        for (row in 0 until rows) clean[strip.top + row]?.let { strip.compare(strip.top + row, it) }
        if (kept + strip.luma.size <= MOST_KEPT) {
            var waits = false
            for (row in 0 until rows) {
                if (!strip.covered[row]) continue
                waiting[strip.top + row] += strip
                waits = true
            }
            if (waits) kept += strip.luma.size
        }
        return strip
    }

    private fun strip(frame: LumaFrame, box: HideBox): Strip {
        val left = (floor(box.x * frameWidth).toInt() - 1).coerceIn(0, frameWidth)
        val right = (ceil(box.right * frameWidth).toInt() + 1).coerceIn(left, frameWidth)
        val top = floor(box.y * frameHeight).toInt().coerceIn(0, frameHeight)
        val bottom = ceil(box.bottom * frameHeight).toInt().coerceIn(top, frameHeight)
        val width = right - left
        val luma = ByteArray(width * (bottom - top))
        for (row in top until bottom) {
            val from = row * frameWidth + left
            frame.luma.copyInto(luma, (row - top) * width, from, from + width)
        }
        return Strip(
            left,
            top,
            width,
            luma,
            BooleanArray(bottom - top) { true },
            BooleanArray(bottom - top),
        )
    }

    /**
     * Whether a row looks like the hidden thing's own, which starts at [own] in the first frame.
     */
    private fun matches(strip: Strip, row: Int, own: Int): Boolean {
        for (near in own - 1..own + 1) {
            val at = near - look.top
            if (at < 0 || at >= look.covered.size) continue
            var sum = 0
            val width = min(strip.width, look.width)
            for (column in 0 until width) {
                sum +=
                    abs(
                        (strip.luma[row * strip.width + column].toInt() and 0xFF) -
                            (look.luma[at * look.width + column].toInt() and 0xFF)
                    )
            }
            if (sum <= width * FOREIGN) return true
        }
        return false
    }

    private fun Strip.compare(row: Int, frame: LumaFrame) {
        val at = (row - top) * width
        val from = row * frameWidth + left
        var sum = 0
        for (column in 0 until width) {
            val difference =
                abs(
                    (luma[at + column].toInt() and 0xFF) -
                        (frame.luma[from + column].toInt() and 0xFF)
                )
            if (difference > SAME) return
            sum += difference
        }
        if (sum <= width * SAME_MEAN) covered[row - top] = false
    }

    private fun Strip.limits(): HideLimits {
        val from = covered.indexOf(true)
        if (from < 0) return if (foreign.any { it }) HideLimits.ALL else HideLimits.NONE
        val to = covered.lastIndexOf(true) + 1
        val cutAbove = (0 until from).any { foreign[it] }
        val cutBelow = (to until covered.size).any { foreign[it] }
        return HideLimits(
            if (cutAbove) max(0, top + from - MARGIN) / frameHeight.toDouble() else 0.0,
            if (cutBelow) min(frameHeight, top + to + MARGIN) / frameHeight.toDouble() else 1.0,
        )
    }

    private companion object {
        const val MARGIN = 2
        const val SAME = 8
        const val SAME_MEAN = 2
        const val FOREIGN = 5
        const val MOST_KEPT = 16_000_000
    }
}
