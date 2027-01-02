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
 * picture, the page's own scroll carries the box. A pinch makes the box larger or smaller with what
 * is in it. When nothing explains a frame, the box stays where it was and the time is reported.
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
        val offsetX: Double,
        val offsetY: Double,
    )

    private class Match(val dx: Int, val dy: Int, val error: Double, val seen: Double)

    private val frameWidth = first.width
    private val frameHeight = first.height
    private val size = box
    private val originX = box.x * frameWidth
    private val originY = box.y * frameHeight
    private var scale = 1.0
    private val reference = patch(first, originX, originY)
    private val scroll = PageScroll(first)
    private var scaled = reference
    private var recent = reference

    // How badly the box may fit before another size is worth trying again.
    private var sameSize = SHARP
    private var previous = first
    private var x = originX
    private var y = originY
    private var speed = 0.0
    private var sideways = 0.0

    var state = State.FOLLOWING
        private set

    val box: HideBox
        get() = HideBox(x / frameWidth, y / frameHeight, size.width * scale, size.height * scale)

    fun add(frame: LumaFrame): State {
        if (frame.width != frameWidth || frame.height != frameHeight) {
            state = State.LOST
            return state
        }
        val page = scroll.add(frame)
        val before = y
        val beside = x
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
        sideways = if (state == State.FOLLOWING) x - beside else 0.0
        previous = frame
        return state
    }

    private fun follow(frame: LumaFrame, page: Double?): Boolean {
        val guesses = listOfNotNull(0.0, page, speed).map { it.roundToInt() }.distinct()
        val columns = listOf(0, sideways.roundToInt()).distinct().map { x.roundToInt() + it }
        val (beside, away) = guesses.partition { page == null || abs(it - page) <= 2 * REACH_Y }
        fun closestTo(rows: List<Int>, patch: Patch): Match? {
            val places = rows.flatMap { row -> columns.map { it to y.roundToInt() + row } }
            if (places.isEmpty()) return null
            return downhill(frame, patch, places)
                ?: places
                    .map { (column, row) -> best(frame, patch, column, row, REACH_X, REACH_Y) }
                    .minBy { it.error }
        }
        // The next row of a list can fit as well as the box's own does between two pixels. So a
        // box that didn't move with the page, as on a header, has to fit far better to be believed.
        val near = { patch: Patch ->
            val moved = closestTo(beside, patch)
            val other = closestTo(away, patch)
            if (moved == null || other == null) moved ?: other
            else {
                val fits = exact(frame, patch, moved)
                val wanted = if (fits <= FITS) fits * FAR_BETTER else fits
                if (exact(frame, patch, other) < wanted) other else moved
            }
        }
        val same = if (page == null) FOUND else SAME
        val match = near(scaled)
        val error = match?.takeIf { it.seen >= MIN_SEEN }?.error ?: UNSEEN
        if (error <= SHARP) {
            sameSize = SHARP
        } else {
            sameSize -= FORGET
            if (error > sameSize) {
                if (resize(frame, error)) return true
                sameSize = error + WORSE
            }
        }
        if (match != null && match.seen >= MIN_SEEN && match.error <= same) {
            settle(frame, scaled, match)
            recent = scaled
            return true
        }
        if (page == null) return false
        val drifted =
            near(recent)?.takeIf { it.seen >= MIN_SEEN && it.error <= CLOSE } ?: return false
        settle(frame, recent, drifted)
        recent = patch(frame, x, y)
        return true
    }

    /** Whether the box's own pixels fit much better a little larger or smaller than they were. */
    private fun resize(frame: LumaFrame, error: Double): Boolean {
        val middleX = x + size.width * frameWidth * scale / 2
        val middleY = y + size.height * frameHeight * scale / 2
        var found: Match? = null
        var fitting = scaled
        var chosen = scale
        fun consider(next: Double) {
            if (next !in SMALLEST..LARGEST) return
            val patch = scaled(next)
            val left = (middleX - size.width * frameWidth * next / 2).roundToInt()
            val top = (middleY - size.height * frameHeight * next / 2).roundToInt()
            var rough = error(frame, patch, left, top, QUICK)
            for (row in top - PINCH_Y..top + PINCH_Y step 2) {
                for (column in left - PINCH_X..left + PINCH_X step 2) {
                    val match = error(frame, patch, column, row, QUICK)
                    if (match.error < rough.error) rough = match
                }
            }
            val match = best(frame, patch, rough.dx, rough.dy, 1, 1)
            if (match.seen < MIN_SEEN || match.error >= (found?.error ?: Double.MAX_VALUE)) return
            found = match
            fitting = patch
            chosen = next
        }
        for (step in PINCHES) consider(scale * step)
        val rough = chosen
        for (step in listOf(1 - PINCH_FINE, 1 + PINCH_FINE)) consider(rough * step)
        val match = found ?: return false
        if (match.error > FOUND || match.error > error * BETTER) return false
        scale = chosen
        scaled = fitting
        sameSize = SHARP
        settle(frame, fitting, match)
        recent = fitting
        return true
    }

    /** The reference as it looks [by] times as large. */
    private fun scaled(by: Double): Patch {
        val left = (reference.left * by).roundToInt()
        val top = (reference.top * by).roundToInt()
        val width = max(1, (reference.width * by).roundToInt())
        val height = max(1, (reference.height * by).roundToInt())
        val luma = ByteArray(width * height)
        for (row in 0 until height) {
            val v =
                ((top + row + 0.5) / by - 0.5 + reference.offsetY - reference.top).coerceIn(
                    0.0,
                    reference.height - 1.0,
                )
            val above = v.toInt()
            val below = min(above + 1, reference.height - 1)
            for (column in 0 until width) {
                val u =
                    ((left + column + 0.5) / by - 0.5 + reference.offsetX - reference.left)
                        .coerceIn(0.0, reference.width - 1.0)
                val near = u.toInt()
                val far = min(near + 1, reference.width - 1)
                fun at(x: Int, y: Int) = reference.luma[y * reference.width + x].toInt() and 0xFF
                val upper = at(near, above) + (at(far, above) - at(near, above)) * (u - near)
                val lower = at(near, below) + (at(far, below) - at(near, below)) * (u - near)
                luma[row * width + column] =
                    (upper + (lower - upper) * (v - above)).toInt().toByte()
            }
        }
        return Patch(left, top, width, height, luma, reference.contrast, 0.0, 0.0)
    }

    private fun search(frame: LumaFrame): Boolean {
        if (scaled.contrast < MIN_CONTRAST) return false
        val column = x.roundToInt()
        var found: Match? = null
        var second = Double.MAX_VALUE
        for (row in -scaled.height / 2..frameHeight - scaled.height / 2) {
            val match = error(frame, scaled, column, row, COARSE)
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
        val match = best(frame, scaled, column, rough.dy, REACH_X, REACH_Y)
        if (match.error > FOUND || second < match.error * DISTINCT) return false
        settle(frame, scaled, match)
        recent = scaled
        return true
    }

    private fun settle(frame: LumaFrame, patch: Patch, match: Match) {
        x = match.dx + patch.offsetX
        y = match.dy + patch.offsetY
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

    /** The quick way to the best place, which almost every frame can take. Null when unsure. */
    private fun downhill(frame: LumaFrame, patch: Patch, places: List<Pair<Int, Int>>): Match? {
        var found = places.map { (x, y) -> error(frame, patch, x, y, COARSE) }.minBy { it.error }
        for (step in 0..REACH_Y) {
            val from = found
            for (row in -1..1) {
                for (column in -1..1) {
                    if (row == 0 && column == 0) continue
                    val match = error(frame, patch, from.dx + column, from.dy + row, COARSE)
                    if (match.error < found.error) found = match
                }
            }
            if (found === from)
                return error(frame, patch, from.dx, from.dy, FINE).takeIf {
                    it.seen == 1.0 && it.error <= SHARP
                }
        }
        return null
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

    /** The error at a match, or halfway to the row of pixels above or below it. */
    private fun exact(frame: LumaFrame, patch: Patch, match: Match): Double =
        if (match.seen < MIN_SEEN) Double.MAX_VALUE
        else
            minOf(
                match.error,
                error(frame, patch, match.dx, match.dy, FINE, between = true).error,
                error(frame, patch, match.dx, match.dy - 1, FINE, between = true).error,
            )

    /**
     * How different the patch looks at a place, as a share of its own contrast. [between] looks
     * halfway between that place and the row of pixels below it.
     */
    private fun error(
        frame: LumaFrame,
        patch: Patch,
        x: Int,
        y: Int,
        samples: Int,
        between: Boolean = false,
    ): Match {
        val left = x + patch.left
        val top = y + patch.top
        val fromX = max(0, -left)
        val toX = min(patch.width, frameWidth - left)
        val fromY = max(0, -top)
        val next = if (between) frameWidth else 0
        val toY = min(patch.height, frameHeight - top - if (between) 1 else 0)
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
                val there =
                    ((frame.luma[b].toInt() and 0xFF) + (frame.luma[b + next].toInt() and 0xFF)) / 2
                sum += min(abs((patch.luma[a].toInt() and 0xFF) - there), MAX_DIFFERENCE)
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
        val right =
            (x + size.width * frameWidth * scale).roundToInt().coerceIn(left + 1, frameWidth)
        val bottom =
            (y + size.height * frameHeight * scale).roundToInt().coerceIn(top + 1, frameHeight)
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

    private fun patch(frame: LumaFrame, exactX: Double, exactY: Double): Patch {
        val x = exactX.roundToInt()
        val y = exactY.roundToInt()
        val width = max(1, (size.width * frameWidth * scale).roundToInt())
        val height = max(1, (size.height * frameHeight * scale).roundToInt())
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
                return Patch(
                    left - x,
                    top - y,
                    right - left,
                    bottom - top,
                    luma,
                    contrast,
                    exactX - x,
                    exactY - y,
                )
            margin *= 2
        }
    }

    private companion object {
        const val MARGIN = 2
        const val MAX_MARGIN = 16
        const val MIN_CONTRAST = 2.0
        const val REACH_X = 4
        const val REACH_Y = 4
        const val QUICK = 250
        const val COARSE = 700
        const val FINE = 6000
        const val MAX_DIFFERENCE = 96
        const val SAME = 0.45
        const val CLOSE = 0.3
        const val FOUND = 0.25
        const val SHARP = 0.12
        const val BETTER = 0.75
        const val FITS = 0.2
        const val FAR_BETTER = 0.5
        const val UNSEEN = 1.0
        const val WORSE = 0.03
        const val FORGET = 0.005
        const val SMALLEST = 0.4
        const val LARGEST = 3.0
        const val PINCH_X = 6
        const val PINCH_Y = 12
        const val PINCH_FINE = 0.0125
        val PINCHES = listOf(0.92, 0.95, 0.975, 1.025, 1.05, 1.08)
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
    private val edges = IntArray(BUCKETS) { ((it + 1) * first.width + BUCKETS - 1) / BUCKETS }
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
        var next = moved(anchor, after, shift + speed)
        if (next == null) {
            anchor = before
            shift = 0.0
            next = moved(before, after, speed)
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

    private fun moved(before: IntArray, after: IntArray, guess: Double): Double? {
        val rows = changed(before, after).filter { texture(after, it) > MIN_TEXTURE }
        if (rows.isEmpty()) return 0.0
        if (rows.size < MIN_ROWS) return null
        val clutter = rows.sumOf { min(texture(after, it, SPREAD), CAP) }.toDouble() / rows.size
        // Rows that slide out from under a header match nothing, so only the better part counts.
        // A page that stopped between two rows of pixels fits neither of them well.
        fun cost(shift: Int, between: Boolean = false, counted: Double = COUNTED): Double {
            tally.fill(0)
            var count = 0
            for (row in rows) {
                val from = row - shift
                if (from < 0 || from >= height || between && from + 1 >= height) continue
                tally[min(distance(before, from, after, row, between), CAP) / TALLY]++
                count++
            }
            if (count < rows.size * MIN_SHARED) return Double.MAX_VALUE
            val wanted = max(1, (count * counted).toInt())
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
        // Rows of a list look alike but for the few that say what they are, so nearly all of them
        // have to count when one way to move is held against another.
        fun fit(shift: Int) =
            min(cost(shift, counted = MOST), cost(shift, between = true, counted = MOST))
        fun sure(shift: Int) = min(cost(shift), cost(shift, between = true))
        val near = guess.roundToInt()
        var best = (near - NEAR..near + NEAR).minBy { fit(it) }
        var least = sure(best)
        if (least > clutter * SURE) {
            // The page jumped, or something else is on screen. The shorter way wins a tie.
            val reach = (height * REACH).toInt()
            val fits = DoubleArray(2 * reach + 1) { fit(it - reach) }
            val enough = fits.min() / CLEARER
            val nearest =
                fits.indices.filter { fits[it] <= enough }.minBy { abs(it - reach - near) }
            val around = max(0, nearest - NEAR)..min(fits.lastIndex, nearest + NEAR)
            best = around.minBy { fits[it] } - reach
            least = sure(best)
        }
        if (least > clutter * LIKELY) return null
        val above = cost(best - 1)
        val below = cost(best + 1)
        val curve = above - 2 * cost(best) + below
        if (curve <= 1e-6 || above == Double.MAX_VALUE || below == Double.MAX_VALUE)
            return best.toDouble()
        return best + ((above - below) / (2 * curve)).coerceIn(-0.5, 0.5)
    }

    private fun changed(before: IntArray, after: IntArray): List<Int> =
        (0 until height).filter { distance(before, it, after, it) > SAME_ROW }

    private fun signature(frame: LumaFrame): IntArray {
        val rows = IntArray(height * BUCKETS)
        val luma = frame.luma
        var at = 0
        for (index in rows.indices) {
            val end = index / BUCKETS * frame.width + edges[index % BUCKETS]
            var sum = 0
            while (at < end) sum += luma[at++].toInt() and 0xFF
            rows[index] = sum
        }
        val share = max(1, frame.width / BUCKETS)
        for (index in rows.indices) rows[index] = rows[index] * SCALE / share
        return rows
    }

    /** [between] compares with what lies halfway between [rowA] and the row after it. */
    private fun distance(
        a: IntArray,
        rowA: Int,
        b: IntArray,
        rowB: Int,
        between: Boolean = false,
    ): Int {
        var sum = 0
        val next = if (between) BUCKETS else 0
        for (bucket in 0 until BUCKETS) {
            val at = rowA * BUCKETS + bucket
            sum += abs((a[at] + a[at + next]) / 2 - b[rowB * BUCKETS + bucket])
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
        const val MOST = 0.9
        const val TALLY = 4
        const val SURE = 0.15
        const val LIKELY = 0.35
        const val CLEARER = 0.9
    }
}
