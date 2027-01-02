package so.cap.kit

import kotlin.math.abs

/** Put [rows] rows of the frame, from [frameTop] down, on the page at [pageTop]. */
data class PageCopy(val frameTop: Int, val rows: Int, val pageTop: Int)

data class StitchStep(
    val outcome: Outcome,
    val copies: List<PageCopy> = emptyList(),
    val restarted: Boolean = false,
) {
    enum class Outcome {
        /** The frame has a place on the page, whether or not it added to it. */
        PLACED,
        /** Nothing on screen to match, so its place is unknown but nothing went wrong. */
        PLAIN,
        LOST,
        FULL,
    }
}

/**
 * Turns the frames of a screen being scrolled into one tall page. It decides where each frame goes
 * and which of its rows are worth keeping; the caller moves the pixels.
 *
 * [usable] is the first frame row that must not be used while scrolling, because Cap's own control
 * covers it. Page rows count from the first frame's top and go negative if the page is scrolled up
 * past where it began.
 */
class ScrollStitcher(val usable: Int, private val maxRows: Int = MAX_ROWS) {
    private val page = PageRows(usable * 4)
    private val matcher = ScrollMatcher(page)
    private var frame: ScrollFrame? = null
    private var placed: ScrollFrame? = null
    private var offset = 0
    private var speed = 0
    private var highest = 0
    private var lowest = 0
    private var header = 0
    private var tallestHeader = 0
    private var footer = usable
    private var clearFrames = 0
    private var lost = false

    /** Whether the page has moved since its first frame. */
    var scrolled = false
        private set

    /** Whether the page was already on the move when its place was last lost. */
    var hurried = false
        private set

    val top: Int
        get() = page.top

    val end: Int
        get() = page.end

    val rows: Int
        get() = page.end - page.top

    fun add(next: ScrollFrame): StitchStep {
        if (frame == null) return restart(next)
        val match =
            matcher.locate(next, header, footer, offset, offset + speed, everywhere = false).let {
                if (it == ScrollMatch.None && lost && scrolled)
                    matcher.locate(next, header, footer, offset, offset, everywhere = true)
                else it
            }
        return when (match) {
            is ScrollMatch.At -> place(next, match)
            ScrollMatch.Plain -> {
                keep(next)
                StitchStep(StitchStep.Outcome.PLAIN)
            }
            ScrollMatch.None -> {
                if (!lost) hurried = abs(speed) >= STILL
                lost = true
                speed = 0
                keep(next)
                StitchStep(StitchStep.Outcome.LOST)
            }
        }
    }

    /**
     * Call when the screen has stopped changing. Until the first scroll the person may still be
     * finding their page, so whatever they settled on becomes the start.
     */
    fun settle(): StitchStep? = frame?.takeIf { lost && !scrolled }?.let { restart(it) }

    /** The last frame, taken without the control, so everything on it can be used. */
    fun finish(last: ScrollFrame): StitchStep {
        if (frame == null) return restart(last, last.rows)
        val match =
            matcher.locate(last, header, footer, offset, offset, everywhere = false).let {
                if (it == ScrollMatch.None)
                    matcher.locate(last, header, footer, offset, offset, everywhere = true)
                else it
            }
        val at = (match as? ScrollMatch.At)?.offset ?: offset.takeIf { match == ScrollMatch.Plain }
        if (at == null) {
            return if (scrolled) StitchStep(StitchStep.Outcome.LOST) else restart(last, last.rows)
        }
        offset = at
        val cleared = if ((match as? ScrollMatch.At)?.exact == true) clearSides(last) else listOf()
        val from =
            if (at + usable >= page.end - MIN_CHUNK)
                maxOf(header, minOf(usable * 2 / 5, page.end - at), page.top - at)
            else {
                val known = page.end - at
                val shows = known < last.rows && matcher.likeness(last, footer, known, at) >= SAME
                if (!shows) return StitchStep(StitchStep.Outcome.PLACED, cleared)
                known
            }
        if (at + from > page.end) return StitchStep(StitchStep.Outcome.LOST, cleared)
        val copy = PageCopy(from, last.rows - from, at + from)
        page.put(last, copy)
        return StitchStep(StitchStep.Outcome.PLACED, cleared + copy)
    }

    private fun restart(first: ScrollFrame, rows: Int = minOf(usable, first.rows)): StitchStep {
        page.clear()
        offset = 0
        speed = 0
        highest = 0
        lowest = 0
        header = 0
        tallestHeader = 0
        footer = usable
        clearFrames = 0
        lost = false
        scrolled = false
        placed = first
        frame = first
        val copy = PageCopy(0, rows, 0)
        page.put(first, copy)
        return StitchStep(StitchStep.Outcome.PLACED, listOf(copy), restarted = true)
    }

    private fun keep(next: ScrollFrame) {
        placed = null
        frame = next
    }

    private fun place(next: ScrollFrame, match: ScrollMatch.At): StitchStep {
        val moved = match.offset - offset
        val before = placed
        placed = next
        frame = next
        speed = if (lost) 0 else moved
        offset = match.offset
        lost = false
        if (abs(moved) >= STILL) scrolled = true
        val copies = mutableListOf<PageCopy>()
        if (before != null && match.exact && abs(moved) >= STILL) {
            findFixed(next, before, moved)
            copies += repair(next, before, moved)
        }
        if (match.exact) copies += clearSides(next)
        if (match.exact || !isBlurred(next)) copies += extend(next, moved)
        val outcome = if (rows >= maxRows) StitchStep.Outcome.FULL else StitchStep.Outcome.PLACED
        return StitchStep(outcome, copies)
    }

    private fun extend(current: ScrollFrame, moved: Int): List<PageCopy> {
        val copies = mutableListOf<PageCopy>()
        val least = if (abs(moved) <= STILL) 1 else maxOf(MIN_CHUNK, usable / 10)
        // Something that keeps the lower rows changing must not hold the page up until it is lost.
        val bottom = if (page.end - offset < usable / 3) usable else footer
        val below = offset + bottom - page.end
        if (below >= least && page.end - offset >= header) {
            val room = maxRows - rows
            val cut = if (moved !in STILL..usable / 4) bottom else quietRow(current, bottom, below)
            val from = page.end - offset
            val copy = PageCopy(from, minOf(cut - from, room), page.end)
            if (copy.rows > 0) {
                page.put(current, copy)
                copies += copy
                lowest = offset
            }
        }
        val above = highest - offset
        val visible = highest + tallestHeader - offset
        if (above >= least && visible <= footer && rows + above <= maxRows) {
            val copy = PageCopy(0, visible, offset)
            page.put(current, copy)
            copies += copy
            highest = offset
        }
        return copies
    }

    /**
     * Cutting between things rather than through them hides the join when something on the page is
     * moving by itself.
     */
    private fun quietRow(current: ScrollFrame, bottom: Int, fresh: Int): Int {
        val first = bottom - fresh / 2
        var best = bottom
        var longest = MIN_GAP
        var run = 0
        for (y in first until bottom) {
            run = if (current.isPlain(y)) run + 1 else 0
            if (run >= longest) {
                longest = run
                best = y - run / 2
            }
        }
        return best
    }

    /**
     * Rows at either end that don't move with the page belong to the app, or are still being drawn.
     * A row that only moves in part, such as one with a floating button on it, counts as well.
     */
    private fun findFixed(current: ScrollFrame, before: ScrollFrame, moved: Int) {
        header = reach(0, 1) { fixed(current, before, moved, it) }
        tallestHeader = maxOf(tallestHeader, header)
        val bottom = usable - reach(usable - 1, -1) { fixed(current, before, moved, it) }
        if (bottom <= footer) {
            clearFrames = 0
            footer = bottom
            val covered = lowest + bottom
            if (covered in (highest + header + 1) until page.end) page.cutTo(covered)
        } else if (++clearFrames >= SETTLED) {
            footer = bottom
        }
    }

    /** How many rows from [first] belong together, allowing for a small gap between them. */
    private inline fun reach(first: Int, step: Int, fixed: (Int) -> Int): Int {
        var score = 0
        var best = 0
        var reached = 0
        for (row in 0 until usable / 2) {
            score += fixed(first + row * step)
            if (score > best) {
                best = score
                reached = row + 1
            }
            if (score < best - usable / 20) break
        }
        return reached
    }

    private fun fixed(current: ScrollFrame, before: ScrollFrame, moved: Int, y: Int): Int {
        var stays = false
        var moves = false
        val from = y + moved
        for (zone in 0 until ScrollFrame.ZONES) {
            val cell = current.cells[y * ScrollFrame.ZONES + zone]
            val edge = current.edge(y, zone)
            if (from in 0 until usable) {
                if (before.cells[from * ScrollFrame.ZONES + zone] != cell) stays = true
                else if (edge) moves = true
            } else if (edge) {
                if (before.cells[y * ScrollFrame.ZONES + zone] == cell) stays = true
                else moves = true
            }
        }
        return if (stays) 2 else if (moves) -1 else 0
    }

    /**
     * A page can be captured before it has finished drawing: blank tiles, a picture's placeholder.
     * Once the same rows have been seen sharper in two frames running, the sharper ones win. They
     * win together, because a picture has plain parts too.
     */
    private fun repair(current: ScrollFrame, before: ScrollFrame, moved: Int): List<PageCopy> {
        val copies = mutableListOf<PageCopy>()
        val start = maxOf(header, usable * 3 / 10, page.top - offset)
        val end = minOf(footer, page.end - offset)
        var first = -1
        var last = -1
        for (y in start..end) {
            val steady = y < end && isSteady(current, before, moved, y)
            if (steady && differs(current, y)) {
                if (first < 0) first = y
                last = y
            } else if (first >= 0 && (!steady || y - last > MAX_GAP)) {
                // Judged on the whole of it, so not while part of it is still to come.
                val whole = (first > start && last < end - 1) || last - first >= usable / 4
                if (whole && isSharper(current, first, last)) {
                    copies += PageCopy(first, last + 1 - first, offset + first)
                }
                first = -1
            }
        }
        copies.forEach { page.put(current, it) }
        return copies
    }

    private fun isSteady(current: ScrollFrame, before: ScrollFrame, moved: Int, y: Int): Boolean {
        val was = y + moved
        return was in 0 until usable &&
            (0 until ScrollFrame.ZONES).all {
                before.cells[was * ScrollFrame.ZONES + it] ==
                    current.cells[y * ScrollFrame.ZONES + it]
            }
    }

    private fun differs(current: ScrollFrame, y: Int): Boolean =
        (0 until ScrollFrame.ZONES).any {
            current.cells[y * ScrollFrame.ZONES + it] != page.cell(offset + y, it)
        }

    private fun isSharper(current: ScrollFrame, first: Int, last: Int): Boolean {
        var here = 0L
        var there = 0L
        for (y in first..last) {
            here += current.detail[y]
            there += page.detail(offset + y)
        }
        // What is beside it on the same rows counts on both sides, so any clear gain will do.
        return here > there + (last + 1 - first) * PLAIN_DETAIL
    }

    /**
     * The scroll bar passes over every row on its way up the screen. The same row seen without it
     * has less going on at the sides.
     */
    private fun clearSides(current: ScrollFrame): List<PageCopy> {
        val copies = mutableListOf<PageCopy>()
        var run = 0
        val end = minOf(footer, page.end - offset)
        for (y in maxOf(header, page.top - offset)..end) {
            val clearer =
                y < end &&
                    current.sides[y] + SIDE_DETAIL <= page.sides(offset + y) &&
                    (0 until ScrollFrame.ZONES).all {
                        current.cells[y * ScrollFrame.ZONES + it] == page.cell(offset + y, it)
                    }
            if (clearer) run++
            else if (run > 0) {
                copies += PageCopy(y - run, run, offset + y - run)
                run = 0
            }
        }
        copies.forEach { page.put(current, it) }
        return copies
    }

    private fun isBlurred(current: ScrollFrame): Boolean {
        var here = 0L
        var there = 0L
        for (y in maxOf(header, page.top - offset) until minOf(footer, page.end - offset)) {
            here += current.detail[y]
            there += page.detail(offset + y)
        }
        return here < there * 4 / 5
    }

    companion object {
        const val MAX_ROWS = 40_000
        private const val STILL = 6
        private const val SAME = 0.8f
        private const val MIN_CHUNK = 48
        private const val MIN_GAP = 6
        private const val SETTLED = 5
        private const val MAX_GAP = 12
        private const val PLAIN_DETAIL = 16
        private const val SIDE_DETAIL = 8
    }
}
