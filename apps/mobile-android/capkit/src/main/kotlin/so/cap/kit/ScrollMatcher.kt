package so.cap.kit

import kotlin.math.abs

internal sealed interface ScrollMatch {
    data class At(val offset: Int, val exact: Boolean) : ScrollMatch

    /** Too little on screen to tell where it is. */
    data object Plain : ScrollMatch

    data object None : ScrollMatch
}

/**
 * Finds which page row a frame's first row sits on. Screen captures are lossless, so rows that show
 * the same content are equal bit for bit: every such pair votes for an offset, and the offsets with
 * the most votes are checked row by row. Anything that moves on its own just fails to vote.
 */
internal class ScrollMatcher(private val page: PageRows) {
    private var heads = IntArray(0)
    private var next = IntArray(0)
    private var votes = IntArray(0)

    fun locate(
        frame: ScrollFrame,
        from: Int,
        to: Int,
        last: Int,
        expected: Int,
        everywhere: Boolean,
    ): ScrollMatch {
        if (edges(frame, from, to) < MIN_EDGES) return ScrollMatch.Plain
        val span = to - from
        val low = if (everywhere) page.top - to else maxOf(page.top - to, last - 2 * span)
        val high = if (everywhere) page.end - from else minOf(page.end - from, last + 2 * span)
        if (high <= low) return ScrollMatch.None

        val candidates = candidates(frame, from, to, low, high, expected, last)
        var best = -1f
        for (offset in candidates) best = maxOf(best, agreement(frame, from, to, offset))
        val needed = if (everywhere) CERTAIN else LIKELY
        if (best >= needed) {
            val close = candidates.filter { agreement(frame, from, to, it) >= best - TIE }
            val chosen = close.minBy { abs(it - expected) }
            if (!everywhere || close.all { abs(it - chosen) <= 1 })
                return ScrollMatch.At(chosen, exact = true)
        }
        if (everywhere) return ScrollMatch.None
        return nearest(frame, from, to, maxOf(low, last - span), minOf(high, last + span))?.let {
            ScrollMatch.At(it, exact = false)
        } ?: ScrollMatch.None
    }

    private fun edges(frame: ScrollFrame, from: Int, to: Int): Int {
        var count = 0
        for (y in from until to) {
            for (zone in 0 until ScrollFrame.ZONES) if (frame.edge(y, zone)) count++
        }
        return count
    }

    private fun candidates(
        frame: ScrollFrame,
        from: Int,
        to: Int,
        low: Int,
        high: Int,
        expected: Int,
        previous: Int,
    ): Set<Int> {
        index(maxOf(page.top, low + from), minOf(page.end, high + to))
        if (votes.size < high - low + 1) votes = IntArray(high - low + 1)
        votes.fill(0, 0, high - low + 1)
        for (y in from until to) {
            for (zone in 0 until ScrollFrame.ZONES) {
                if (!frame.edge(y, zone)) continue
                val hash = frame.cells[y * ScrollFrame.ZONES + zone]
                val head = heads[slot(hash, zone)]
                var first = low
                var last = high
                var found = 0
                each(head, hash, zone) { row -> if (row - y in first..last) found++ }
                if (found > COMMON) {
                    // A list repeats itself all the way down, so only its nearest rows can tell.
                    first = maxOf(low, expected - (to - from) / 2)
                    last = minOf(high, expected + (to - from) / 2)
                    found = 0
                    each(head, hash, zone) { row -> if (row - y in first..last) found++ }
                }
                if (found == 0 || found > COMMON) continue
                each(head, hash, zone) { row ->
                    if (row - y in first..last) votes[row - y - low] += WEIGHT / found
                }
            }
        }
        val chosen = linkedSetOf<Int>()
        repeat(PEAKS) {
            var peak = -1
            var most = 0
            for (at in 0..high - low) {
                if (votes[at] > most) {
                    most = votes[at]
                    peak = at
                }
            }
            if (peak >= 0) {
                chosen += peak + low
                votes[peak] = 0
            }
        }
        if (expected in low..high) chosen += expected
        if (previous in low..high) chosen += previous
        return chosen
    }

    private var indexed = 0

    private fun index(from: Int, to: Int) {
        val entries = maxOf(0, to - from) * ScrollFrame.ZONES
        var size = 1024
        while (size < entries) size = size shl 1
        if (heads.size != size) heads = IntArray(size)
        heads.fill(-1)
        if (next.size < entries) next = IntArray(entries)
        indexed = from
        for (row in from until to) {
            for (zone in 0 until ScrollFrame.ZONES) {
                if (!page.edge(row, zone)) continue
                val slot = slot(page.cell(row, zone), zone)
                val entry = (row - from) * ScrollFrame.ZONES + zone
                next[entry] = heads[slot]
                heads[slot] = entry
            }
        }
    }

    private fun slot(hash: Int, zone: Int): Int {
        val mixed = (hash + zone) * -1640531527
        return (mixed xor (mixed ushr 15)) and (heads.size - 1)
    }

    private inline fun each(head: Int, hash: Int, zone: Int, found: (Int) -> Unit) {
        var entry = head
        while (entry >= 0) {
            val row = indexed + entry / ScrollFrame.ZONES
            if (entry % ScrollFrame.ZONES == zone && page.cell(row, zone) == hash) found(row)
            entry = next[entry]
        }
    }

    /** The share of rows with something on them that show the same thing on the page. */
    fun agreement(frame: ScrollFrame, from: Int, to: Int, offset: Int): Float {
        val first = maxOf(from, page.top - offset)
        val last = minOf(to, page.end - offset)
        var same = 0
        var total = 0
        for (y in first until last) {
            for (zone in 0 until ScrollFrame.ZONES) {
                val row = offset + y
                if (!frame.edge(y, zone) && !page.edge(row, zone)) continue
                total++
                if (frame.cells[y * ScrollFrame.ZONES + zone] == page.cell(row, zone)) same++
            }
        }
        // A sliver of overlap can agree by chance, so it is held against what the frame has to
        // show.
        return if (same < MIN_EDGES) 0f
        else same.toFloat() / maxOf(total, edges(frame, from, to) / LEAST_OVERLAP)
    }

    /**
     * The same share, where there may be next to nothing to go by. Nothing against nothing is 1.
     */
    fun likeness(frame: ScrollFrame, from: Int, to: Int, offset: Int): Float {
        var same = 0
        var total = 0
        for (y in from until to) {
            for (zone in 0 until ScrollFrame.ZONES) {
                if (!frame.edge(y, zone) && !page.edge(offset + y, zone)) continue
                total++
                if (frame.cells[y * ScrollFrame.ZONES + zone] == page.cell(offset + y, zone)) same++
            }
        }
        return if (total == 0) 1f else same.toFloat() / total
    }

    private fun nearest(frame: ScrollFrame, from: Int, to: Int, low: Int, high: Int): Int? {
        var best = Float.MAX_VALUE
        var at = low
        val costs = FloatArray(maxOf(0, high - low + 1))
        for (offset in low..high) {
            val cost = difference(frame, from, to, offset, ROUGH_ROWS, 2)
            costs[offset - low] = cost
            if (cost < best) {
                best = cost
                at = offset
            }
        }
        if (best == Float.MAX_VALUE) return null
        var rival = Float.MAX_VALUE
        for (offset in low..high) {
            if (abs(offset - at) > NEAR) rival = minOf(rival, costs[offset - low])
        }
        val exact = difference(frame, from, to, at, 1, 1)
        return at.takeIf { exact < CLOSE && best < rival * CLEAR }
    }

    private fun difference(
        frame: ScrollFrame,
        from: Int,
        to: Int,
        offset: Int,
        rowStep: Int,
        binStep: Int,
    ): Float {
        val first = maxOf(from, page.top - offset)
        val last = minOf(to, page.end - offset)
        if (last - first < (to - from) / 4) return Float.MAX_VALUE
        var sum = 0L
        var count = 0
        var y = first
        while (y < last) {
            var bin = 0
            while (bin < ScrollFrame.BINS) {
                val here = frame.luma[y * ScrollFrame.BINS + bin].toInt() and 0xFF
                sum += minOf(abs(here - page.luma(offset + y, bin)), OUTLIER)
                count++
                bin += binStep
            }
            y += rowStep
        }
        return sum.toFloat() / count
    }

    private companion object {
        const val MIN_EDGES = 24
        const val LEAST_OVERLAP = 5
        const val COMMON = 24
        const val WEIGHT = 240
        const val PEAKS = 6
        const val LIKELY = 0.35f
        const val CERTAIN = 0.6f
        const val TIE = 0.03f
        const val ROUGH_ROWS = 8
        const val NEAR = 8
        const val OUTLIER = 48
        const val CLOSE = 2.5f
        const val CLEAR = 0.6f
    }
}
