package so.cap.kit

import kotlin.math.abs

/** A box on its way from one setting of a paragraph to the next. */
data class FoldedBox(val box: FlowBox, val alpha: Float, val squeeze: Float = 1f)

/**
 * Closes a paragraph over its cuts, or opens it again. Words that keep their line slide along it.
 * Words that change line turn faint, change line together in one instant and come back, so at every
 * moment each word is there once and no line stands empty. Cut words are squeezed into their mark
 * while it appears in their place.
 */
class WordFold(private val from: WordFlow, private val to: WordFlow) {
    private enum class Role {
        STAYS,
        FOLDS,
        OPENS,
        LEAVES,
        COMES,
        CLOSES,
        GROWS;

        fun alpha(time: Float): Float =
            when (this) {
                STAYS -> 1f
                FOLDS -> 1 - along(time, 0f, CROSSED)
                OPENS -> along(time, 0f, CROSSED)
                LEAVES -> if (time < TURN) 1 - (1 - FAINT) * along(time, 0f, TURN) else 0f
                COMES -> if (time < TURN) 0f else FAINT + (1 - FAINT) * along(time, TURN, BACK)
                CLOSES -> 1 - along(time, 0f, TURN)
                GROWS -> along(time, TURN, BACK)
            }
    }

    /** Where a box begins and ends in reading order, whichever way the paragraph runs. */
    private class Place(val start: Float, val end: Float)

    private class Part(val box: FlowBox, val role: Role) {
        var before: Place? = null
        var after: Place? = null
    }

    private val extent = (from.boxes + to.boxes).maxOfOrNull { it.right } ?: 0f

    private val parts: List<Part> =
        (0 until maxOf(from.lines, to.lines)).flatMap { line ->
            val before = from.on(line)
            val after = to.on(line)
            if (before == after) after.map { it.staying() }
            else sliding(before, after) ?: (before.map(::leaving) + after.map(::coming))
        }

    fun at(time: Float): List<FoldedBox> {
        val slide = slide(time)
        return parts.mapNotNull { part ->
            val alpha = part.role.alpha(time)
            if (alpha <= 0f) return@mapNotNull null
            val before = part.before ?: return@mapNotNull null
            val after = part.after ?: return@mapNotNull null
            val start = before.start + (after.start - before.start) * slide
            val width = (before.end + (after.end - before.end) * slide - start).coerceAtLeast(0f)
            FoldedBox(
                part.box.copy(
                    left = if (to.rightToLeft) -start - width else start,
                    width = width,
                ),
                alpha,
                if (part.box.width > 0) (width / part.box.width).coerceAtMost(1f) else 1f,
            )
        }
    }

    /**
     * How many lines tall the paragraph is. It has room for every line before the words change to
     * it, and closes up behind them afterwards.
     */
    fun lines(time: Float): Float {
        val done = if (to.lines > from.lines) along(time, 0f, TURN) else along(time, TURN, BACK)
        return from.lines + (to.lines - from.lines) * eased(done)
    }

    /** How far the words that keep their line are, for whatever has to travel with them. */
    fun slide(time: Float): Float = eased(along(time, 0f, SLID))

    /** What is left of the words that are being cut, one band for each line they are on. */
    fun cutting(time: Float): List<FlowBand> =
        at(time)
            .filter { !it.box.cut && to.box(it.box.tokens.first)?.cut == true }
            .groupBy { it.box.line to to.box(it.box.tokens.first)?.tokens }
            .map { (place, boxes) ->
                FlowBand(place.first, boxes.minOf { it.box.left }, boxes.maxOf { it.box.right })
            }

    /** Lays a line out as one row that moves in order, or gives up if it can't be one. */
    private fun sliding(before: List<FlowBox>, after: List<FlowBox>): List<Part>? {
        if (!before.inOrder() || !after.inOrder()) return null
        val row = mutableListOf<Part>()
        val kept = after.filter { box -> before.any { it.isSame(box) } }
        for (box in kept) row += box.staying(before.first { it.isSame(box) })
        val gone = before.filter { box -> kept.none { it.isSame(box) } }
        val new = after.filter { box -> kept.none { it.isSame(box) } }
        for (group in (gone + new).overlapping()) {
            val old = group.filter { box -> gone.any { it === box } }
            val next = group.filter { box -> new.any { it === box } }
            if (old.isEmpty() || next.isEmpty()) {
                row += old.map { Part(it, if (to.has(it)) Role.LEAVES else Role.CLOSES) }
                row += next.map {
                    Part(it, if (it.cut || from.has(it)) Role.COMES else Role.GROWS)
                }
                continue
            }
            if (!old.single(next) && !next.single(old)) return null
            row += crossing(old, next)
        }
        row.sortBy { it.box.tokens.first }
        val first = row.indexOfFirst { it.isPlaced }
        if (first < 0) return null
        val moved = row.filter { it.isPlaced }.maxOf(::travel)
        if (moved > extent * FARTHEST) return null
        for (index in first - 1 downTo 0) row[index].placeBefore(row[index + 1])
        for (index in first + 1..row.lastIndex) {
            if (!row[index].isPlaced) row[index].placeAfter(row[index - 1])
        }
        return row
    }

    /** Words and the mark they fold into fill the same room all the way, however wide it is. */
    private fun crossing(old: List<FlowBox>, next: List<FlowBox>): List<Part> {
        val was = Place(old.minOf { it.begin }, old.maxOf { it.finish })
        val will = Place(next.minOf { it.begin }, next.maxOf { it.finish })
        return old.map { box ->
            Part(box, Role.FOLDS).apply {
                before = box.place
                after = box.place.moved(was, will)
            }
        } +
            next.map { box ->
                Part(box, Role.OPENS).apply {
                    before = box.place.moved(will, was)
                    after = box.place
                }
            }
    }

    private fun Place.moved(from: Place, to: Place): Place {
        val scale = (to.end - to.start) / (from.end - from.start).coerceAtLeast(1f)
        return Place(to.start + (start - from.start) * scale, to.start + (end - from.start) * scale)
    }

    private val Part.isPlaced: Boolean
        get() = before != null && after != null

    private fun travel(part: Part): Float {
        val before = part.before ?: return 0f
        val after = part.after ?: return 0f
        return abs(after.start - before.start)
    }

    private fun Part.placeBefore(next: Part) {
        val was = next.before?.start ?: return
        val will = next.after?.start ?: return
        when (role) {
            Role.CLOSES -> put(box.place, Place(will, will))
            Role.GROWS -> put(Place(was, was), box.place)
            Role.COMES -> put(box.place.by(was - will), box.place)
            else -> put(box.place, box.place.by(will - was))
        }
    }

    private fun Part.placeAfter(previous: Part) {
        val was = previous.before?.end ?: return
        val will = previous.after?.end ?: return
        when (role) {
            Role.CLOSES -> put(box.place, Place(will, will))
            Role.GROWS -> put(Place(was, was), box.place)
            Role.COMES -> put(box.place.by(was - will), box.place)
            else -> put(box.place, box.place.by(will - was))
        }
    }

    private fun Part.put(before: Place, after: Place) {
        this.before = before
        this.after = after
    }

    private fun Place.by(distance: Float) = Place(start + distance, end + distance)

    private fun FlowBox.staying(before: FlowBox = this) =
        Part(this, Role.STAYS).also { it.put(before.place, place) }

    private fun leaving(box: FlowBox) = Part(box, Role.LEAVES).also { it.put(box.place, box.place) }

    private fun coming(box: FlowBox) = Part(box, Role.COMES).also { it.put(box.place, box.place) }

    private val FlowBox.begin: Float
        get() = if (to.rightToLeft) -right else left

    private val FlowBox.finish: Float
        get() = if (to.rightToLeft) -left else right

    private val FlowBox.place: Place
        get() = Place(begin, finish)

    private fun FlowBox.isSame(other: FlowBox) = tokens == other.tokens && cut == other.cut

    private fun WordFlow.has(box: FlowBox) = box(box.tokens.first)?.isSame(box) == true

    /** Whether one box here stands for everything in [others]. */
    private fun List<FlowBox>.single(others: List<FlowBox>): Boolean =
        size == 1 &&
            others.all { it.tokens.first in first().tokens && it.tokens.last in first().tokens }

    private fun List<FlowBox>.overlapping(): List<List<FlowBox>> {
        val groups = mutableListOf<MutableList<FlowBox>>()
        for (box in sortedBy { it.tokens.first }) {
            val group = groups.lastOrNull()
            if (group != null && group.any { it.tokens.last >= box.tokens.first }) group += box
            else groups += mutableListOf(box)
        }
        return groups
    }

    /** A line that mixes directions doesn't move in one way, so its words change place faintly. */
    private fun List<FlowBox>.inOrder(): Boolean =
        zipWithNext().all { (one, next) -> next.begin >= one.finish }

    companion object {
        const val MILLIS = 400

        /** What a word never gets fainter than while it changes line. */
        const val FAINT = 0.3f

        /** When words change line. */
        const val TURN = 0.3f
        private const val CROSSED = 0.5f
        private const val BACK = 0.75f
        private const val SLID = 0.75f

        /** A line that has to go farther than this share of the page changes in place instead. */
        private const val FARTHEST = 0.4f

        private fun along(time: Float, start: Float, end: Float) =
            ((time - start) / (end - start)).coerceIn(0f, 1f)

        private fun eased(time: Float) = time * time * (3 - 2 * time)
    }
}
