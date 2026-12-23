package so.cap.kit

import kotlin.math.abs
import kotlin.math.max
import kotlin.math.min
import kotlin.math.roundToInt

/**
 * Follows one hidden area from frame to frame, in either direction of time.
 *
 * The box's own pixels from the frame it was placed on are the reference throughout, so small
 * errors do not add up. When they can't be seen, because the box is under a header or off the
 * picture, the page's own scroll carries the box. When neither explains a frame, the box stays
 * where it was and the time is reported.
 */
class HideTracker(first: LumaFrame, box: HideBox) {
    enum class State {
        FOLLOWING,
        CARRIED,
        LOST,
    }

    private class Patch(
        val left: Int,
        val top: Int,
        val width: Int,
        val height: Int,
        val luma: ByteArray,
        val contrast: Double,
    )

    private class Match(val dx: Int, val dy: Int, val error: Double, val seen: Double)

    private val frameWidth = first.width
    private val frameHeight = first.height
    private val size = box
    private val originX = box.x * frameWidth
    private val originY = box.y * frameHeight
    private val reference = patch(first, originX.roundToInt(), originY.roundToInt())
    private val scroll = PageScroll(first)
    private var recent = reference
    private var previous = first
    private var x = originX
    private var y = originY
    private var speed = 0.0

    var state = State.FOLLOWING
        private set

    val box: HideBox
        get() = size.copy(x = x / frameWidth, y = y / frameHeight)

    fun add(frame: LumaFrame): State {
        if (frame.width != frameWidth || frame.height != frameHeight) {
            state = State.LOST
            return state
        }
        val page = scroll.add(frame)
        val before = y
        state =
            when {
                state == State.LOST -> if (search(frame)) State.FOLLOWING else State.LOST
                follow(frame, page) -> State.FOLLOWING
                page != null -> {
                    y += page
                    State.CARRIED
                }
                unchanged(frame) -> State.CARRIED
                search(frame) -> State.FOLLOWING
                else -> State.LOST
            }
        speed = if (state == State.LOST) 0.0 else y - before
        previous = frame
        return state
    }

    private fun follow(frame: LumaFrame, page: Double?): Boolean {
        val guesses = listOfNotNull(0.0, page, speed).map { it.roundToInt() }.distinct()
        val near = { patch: Patch ->
            guesses
                .map { best(frame, patch, x.roundToInt(), y.roundToInt() + it, REACH_X, REACH_Y) }
                .minByOrNull { it.error }
        }
        val same = if (page == null) FOUND else SAME
        val match = near(reference)?.takeIf { it.seen >= MIN_SEEN && it.error <= same }
        if (match != null) {
            settle(frame, reference, match)
            recent = reference
            return true
        }
        if (page == null) return false
        val drifted =
            near(recent)?.takeIf { it.seen >= MIN_SEEN && it.error <= CLOSE } ?: return false
        settle(frame, recent, drifted)
        recent = patch(frame, x.roundToInt(), y.roundToInt())
        return true
    }

    private fun search(frame: LumaFrame): Boolean {
        if (reference.contrast < MIN_CONTRAST) return false
        val column = x.roundToInt()
        var found: Match? = null
        var second = Double.MAX_VALUE
        for (row in -reference.height / 2..frameHeight - reference.height / 2) {
            val match = error(frame, reference, column, row, COARSE)
            if (match.seen < MIN_SEARCH_SEEN) continue
            val best = found
            when {
                best == null || match.error < best.error -> {
                    if (best != null && abs(best.dy - row) > REACH_Y) second = best.error
                    found = match
                }
                abs(best.dy - row) > REACH_Y -> second = min(second, match.error)
            }
        }
        val rough = found ?: return false
        val match = best(frame, reference, column, rough.dy, REACH_X, REACH_Y)
        if (match.error > FOUND || second < match.error * DISTINCT) return false
        settle(frame, reference, match)
        recent = reference
        return true
    }

    private fun settle(frame: LumaFrame, patch: Patch, match: Match) {
        x = match.dx + originX - originX.roundToInt()
        y = match.dy + originY - originY.roundToInt()
        y += fraction(match.error) { error(frame, patch, match.dx, match.dy + it, FINE).error }
        x += fraction(match.error) { error(frame, patch, match.dx + it, match.dy, FINE).error }
    }

    private fun fraction(centre: Double, at: (Int) -> Double): Double {
        val before = at(-1)
        val after = at(1)
        val curve = before - 2 * centre + after
        if (curve <= 1e-6 || before == Double.MAX_VALUE || after == Double.MAX_VALUE) return 0.0
        return ((before - after) / (2 * curve)).coerceIn(-0.5, 0.5)
    }

    private fun best(frame: LumaFrame, patch: Patch, x: Int, y: Int, dx: Int, dy: Int): Match {
        var found = error(frame, patch, x, y, COARSE)
        for (row in y - dy..y + dy) {
            for (column in x - dx..x + dx) {
                val match = error(frame, patch, column, row, COARSE)
                if (match.error < found.error) found = match
            }
        }
        return error(frame, patch, found.dx, found.dy, FINE)
    }

    /** How different the patch looks at a place, as a share of its own contrast. */
    private fun error(frame: LumaFrame, patch: Patch, x: Int, y: Int, samples: Int): Match {
        val left = x + patch.left
        val top = y + patch.top
        val fromX = max(0, -left)
        val toX = min(patch.width, frameWidth - left)
        val fromY = max(0, -top)
        val toY = min(patch.height, frameHeight - top)
        if (toX <= fromX || toY <= fromY) return Match(x, y, Double.MAX_VALUE, 0.0)
        val area = (toX - fromX) * (toY - fromY)
        val step = max(1, kotlin.math.sqrt(area / samples.toDouble()).toInt())
        var sum = 0
        var count = 0
        var row = fromY
        while (row < toY) {
            var a = row * patch.width + fromX + row % step
            var b = (top + row) * frameWidth + left + fromX + row % step
            val end = row * patch.width + toX
            while (a < end) {
                sum +=
                    min(
                        abs((patch.luma[a].toInt() and 0xFF) - (frame.luma[b].toInt() and 0xFF)),
                        MAX_DIFFERENCE,
                    )
                count++
                a += step
                b += step
            }
            row += step
        }
        val seen = area / (patch.width * patch.height).toDouble()
        if (count == 0) return Match(x, y, Double.MAX_VALUE, seen)
        return Match(x, y, sum / count.toDouble() / max(patch.contrast, MIN_CONTRAST), seen)
    }

    private fun unchanged(frame: LumaFrame): Boolean {
        val left = x.roundToInt().coerceIn(0, frameWidth - 1)
        val top = y.roundToInt().coerceIn(0, frameHeight - 1)
        val right = (x + size.width * frameWidth).roundToInt().coerceIn(left + 1, frameWidth)
        val bottom = (y + size.height * frameHeight).roundToInt().coerceIn(top + 1, frameHeight)
        var changed = 0
        for (row in top until bottom) {
            for (index in row * frameWidth + left until row * frameWidth + right) {
                val difference =
                    (frame.luma[index].toInt() and 0xFF) - (previous.luma[index].toInt() and 0xFF)
                if (abs(difference) > QUIET) changed++
            }
        }
        return changed <= (right - left) * (bottom - top) * MAX_CHANGED
    }

    private fun patch(frame: LumaFrame, x: Int, y: Int): Patch {
        val width = max(1, (size.width * frameWidth).roundToInt())
        val height = max(1, (size.height * frameHeight).roundToInt())
        var margin = MARGIN
        while (true) {
            val left = max(0, x - margin)
            val top = max(0, y - margin)
            val right = min(frameWidth, x + width + margin).coerceAtLeast(left + 1)
            val bottom = min(frameHeight, y + height + margin).coerceAtLeast(top + 1)
            val luma = ByteArray((right - left) * (bottom - top))
            var sum = 0L
            for (row in top until bottom) {
                for (column in left until right) {
                    val value = frame.luma[row * frameWidth + column]
                    luma[(row - top) * (right - left) + column - left] = value
                    sum += value.toInt() and 0xFF
                }
            }
            val mean = sum.toDouble() / luma.size
            val contrast = luma.sumOf { abs((it.toInt() and 0xFF) - mean) } / luma.size
            if (contrast >= MIN_CONTRAST || margin >= MAX_MARGIN)
                return Patch(left - x, top - y, right - left, bottom - top, luma, contrast)
            margin *= 2
        }
    }

    private companion object {
        const val MARGIN = 2
        const val MAX_MARGIN = 16
        const val MIN_CONTRAST = 2.0
        const val REACH_X = 2
        const val REACH_Y = 4
        const val COARSE = 700
        const val FINE = 6000
        const val MAX_DIFFERENCE = 96
        const val SAME = 0.45
        const val CLOSE = 0.3
        const val FOUND = 0.25
        const val DISTINCT = 1.6
        const val MIN_SEEN = 0.5
        const val MIN_SEARCH_SEEN = 0.8
        const val QUIET = 10
        const val MAX_CHANGED = 0.02
    }
}

/**
 * How far the page moved between frames, read from what each row looks like. Frames are compared
 * with one kept from earlier for as long as they overlap, so slow scrolling does not drift.
 */
class PageScroll(first: LumaFrame) {
    private val height = first.height
    private var previous = signature(first)
    private var anchor = previous
    private var shift = 0.0
    private var speed = 0.0
    private val tally = IntArray(CAP / TALLY + 1)

    /** Rows the content moved down by, 0 for a still page, null when no scroll explains it. */
    fun add(frame: LumaFrame): Double? {
        val before = previous
        val after = signature(frame)
        previous = after
        if (changed(before, after).size < height * STILL) {
            speed = 0.0
            return 0.0
        }
        var next = moved(anchor, after, shift, shift + speed)
        if (next == null) {
            anchor = before
            shift = 0.0
            next = moved(before, after, 0.0, speed)
        }
        if (next == null) {
            anchor = after
            shift = 0.0
            speed = 0.0
            return null
        }
        speed = next - shift
        shift = next
        if (abs(shift) > height * KEEP) {
            anchor = after
            shift = 0.0
        }
        return speed
    }

    private fun moved(
        before: IntArray,
        after: IntArray,
        still: Double,
        guess: Double,
    ): Double? {
        val rows = changed(before, after).filter { texture(after, it) > MIN_TEXTURE }
        if (rows.isEmpty()) return 0.0
        if (rows.size < MIN_ROWS) return null
        val clutter = rows.sumOf { min(texture(after, it, SPREAD), CAP) }.toDouble() / rows.size
        // Rows that slide out from under a header match nothing, so only the better part counts.
        fun cost(shift: Int): Double {
            tally.fill(0)
            var count = 0
            for (row in rows) {
                val from = row - shift
                if (from < 0 || from >= height) continue
                tally[min(distance(before, from, after, row), CAP) / TALLY]++
                count++
            }
            if (count < rows.size * MIN_SHARED) return Double.MAX_VALUE
            val wanted = max(1, (count * COUNTED).toInt())
            var left = wanted
            var sum = 0.0
            for (bin in tally.indices) {
                val taken = min(left, tally[bin])
                sum += taken * (bin + 0.5) * TALLY
                left -= taken
                if (left == 0) break
            }
            return sum / wanted
        }
        var best = 0
        var least = Double.MAX_VALUE
        fun consider(shifts: IntRange) {
            for (shift in shifts) {
                val value = cost(shift)
                if (value < least) {
                    least = value
                    best = shift
                }
            }
        }
        val near = guess.roundToInt()
        consider(near - NEAR..near + NEAR)
        val rested = still.roundToInt()
        if (abs(rested - near) > NEAR) consider(rested - NEAR..rested + NEAR)
        if (least > clutter * SURE) {
            // Rows of a list look alike, so a jump by whole rows has to be a much better answer
            // than the scroll already under way.
            val expected = least
            val steady = best
            val reach = (height * REACH).toInt()
            consider(-reach..reach)
            if (expected <= clutter * LIKELY && least > expected * CLEARER) {
                least = expected
                best = steady
            }
        }
        if (least > clutter * LIKELY) return null
        val above = cost(best - 1)
        val below = cost(best + 1)
        val curve = above - 2 * least + below
        if (curve <= 1e-6 || above == Double.MAX_VALUE || below == Double.MAX_VALUE)
            return best.toDouble()
        return best + ((above - below) / (2 * curve)).coerceIn(-0.5, 0.5)
    }

    private fun changed(before: IntArray, after: IntArray): List<Int> =
        (0 until height).filter { distance(before, it, after, it) > SAME_ROW }

    private fun signature(frame: LumaFrame): IntArray {
        val rows = IntArray(height * BUCKETS)
        for (row in 0 until height) {
            for (column in 0 until frame.width) {
                rows[row * BUCKETS + column * BUCKETS / frame.width] +=
                    frame.luma[row * frame.width + column].toInt() and 0xFF
            }
        }
        val share = max(1, frame.width / BUCKETS)
        for (index in rows.indices) rows[index] = rows[index] * SCALE / share
        return rows
    }

    private fun distance(a: IntArray, rowA: Int, b: IntArray, rowB: Int): Int {
        var sum = 0
        for (bucket in 0 until BUCKETS) {
            sum += abs(a[rowA * BUCKETS + bucket] - b[rowB * BUCKETS + bucket])
        }
        return sum
    }

    private fun texture(rows: IntArray, row: Int, reach: Int = 1): Int {
        val above = if (row >= reach) distance(rows, row, rows, row - reach) else 0
        val below = if (row < height - reach) distance(rows, row, rows, row + reach) else 0
        return max(above, below)
    }

    private companion object {
        const val BUCKETS = 12
        const val SCALE = 4
        const val SAME_ROW = 60
        const val MIN_TEXTURE = 48
        const val SPREAD = 4
        const val CAP = 1200
        const val STILL = 0.004
        const val KEEP = 0.2
        const val MIN_ROWS = 6
        const val MIN_SHARED = 0.4
        const val NEAR = 5
        const val REACH = 0.6
        const val COUNTED = 0.7
        const val TALLY = 4
        const val SURE = 0.15
        const val LIKELY = 0.35
        const val CLEARER = 0.5
    }
}
