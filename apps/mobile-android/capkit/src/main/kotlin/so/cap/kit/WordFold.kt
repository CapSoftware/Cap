package so.cap.kit

/** A box on its way from one setting of a paragraph to the next. */
data class FoldedBox(val box: FlowBox, val alpha: Float, val squeeze: Float = 1f)

/**
 * Closes a paragraph over its cuts in two beats. First whatever has to go fades out, and only then
 * does the rest close up. Words that stay on their line slide along it, and a line that is broken
 * anew comes back whole, so no two boxes ever share a place and every line keeps its edge.
 */
class WordFold(private val from: WordFlow, private val to: WordFlow) {
    private class Span(val start: Float, val end: Float) {
        fun of(time: Float) = ((time - start) / (end - start)).coerceIn(0f, 1f)
    }

    private class Part(
        val box: FlowBox,
        val left: Float,
        val right: Float,
        val enter: Span? = null,
        val leave: Span? = null,
        val foldsTo: Float? = null,
    )

    private val parts = buildList {
        val (closing, broken) =
            (0 until maxOf(from.lines, to.lines)).partition { from.on(it).keepsItsStart(to.on(it)) }
        for (line in closing) addAll(closing(from.on(line), to.on(line)))
        val step = minOf(RIPPLE, LAST_RIPPLE / broken.size.coerceAtLeast(1))
        broken.forEachIndexed { index, line -> addAll(brokenAnew(line, FIRST_LINE + index * step)) }
    }

    fun at(time: Float): List<FoldedBox> {
        val slide = slide(time)
        return parts.mapNotNull { part ->
            val left = part.left + (part.box.left - part.left) * slide
            val right = part.right + (part.box.right - part.right) * slide
            val gone = part.leave?.of(time) ?: 0f
            val alpha = (part.enter?.of(time) ?: 1f) * (1 - gone)
            if (alpha <= 0f) return@mapNotNull null
            if (part.foldsTo == null)
                return@mapNotNull FoldedBox(
                    part.box.copy(left = left, width = right - left),
                    alpha,
                )
            val squeeze = 1 - gone * SQUEEZE
            FoldedBox(
                part.box.copy(
                    left = part.foldsTo + (left - part.foldsTo) * squeeze,
                    width = part.box.width * squeeze,
                ),
                alpha,
                squeeze,
            )
        }
    }

    /** How many lines tall the paragraph is, so what follows it moves with the words. */
    fun lines(time: Float): Float = from.lines + (to.lines - from.lines) * slide(time)

    /** How far the second beat is, for whatever has to travel with the words. */
    fun slide(time: Float): Float {
        val left = 1 - SLIDE.of(time)
        return 1 - left * left * left
    }

    private fun closing(before: List<FlowBox>, after: List<FlowBox>): List<Part> {
        val stays = after.mapNotNull { box ->
            before.firstOrNull { it.tokens == box.tokens && it.cut == box.cut }
        }
        val leaving = before.filter { it !in stays }.map { leaving(it, before, OUT) }
        var pushed = 0f
        val rest = after.mapIndexed { index, box ->
            val was =
                before.firstOrNull { it.tokens == box.tokens && it.cut == box.cut }
                    ?: before
                        .filter { box.cut && it.tokens overlaps box.tokens }
                        .takeIf {
                            it.isNotEmpty() && it.all { under -> under.tokens within box.tokens }
                        }
                        ?.let { under ->
                            val left = under.minOf { it.left }
                            box.copy(left = left, width = under.maxOf { it.right } - left)
                        }
            if (was != null) {
                val push = if (to.rightToLeft) was.left - box.left else was.right - box.right
                pushed =
                    if (index == 0) push
                    else if (to.rightToLeft) minOf(pushed, push) else maxOf(pushed, push)
            }
            when {
                was != null && was in stays -> Part(box, was.left, was.right)
                was != null -> Part(box, was.left, was.right, enter = MARK)
                from.boxes.any { it.cut && it.tokens overlaps box.tokens } ->
                    Part(box, box.left, box.right, enter = LATE)
                else -> Part(box, box.left + pushed, box.right + pushed, enter = FOLLOW)
            }
        }
        return leaving + rest
    }

    /** Lines change one after the other, so the paragraph is never empty while it is set anew. */
    private fun brokenAnew(line: Int, start: Float): List<Part> {
        val turn = start + LINE_OUT
        val goes = if (line >= to.lines) OUT else Span(start, turn)
        val comes = if (line >= from.lines) LATE else Span(turn, turn + LINE_IN)
        val cut = Span(0f, minOf(OUT.end, goes.end))
        return from.on(line).map { box ->
            leaving(box, listOf(box), if (to.box(box.tokens.first)?.cut == true) cut else goes)
        } + to.on(line).map { Part(it, it.left, it.right, enter = comes) }
    }

    /** Words that are cut together fold as one, towards where their mark will be. */
    private fun leaving(box: FlowBox, with: List<FlowBox>, span: Span): Part {
        val mark = to.box(box.tokens.first)?.takeIf { it.cut }
        val run =
            mark?.let { cut ->
                with
                    .filter { it.tokens overlaps cut.tokens }
                    .takeIf { run -> run.all { it.tokens within cut.tokens } }
            } ?: listOf(box)
        val middle = (run.minOf(FlowBox::left) + run.maxOf(FlowBox::right)) / 2
        return Part(
            box,
            box.left,
            box.right,
            leave = span,
            foldsTo = middle.takeIf { mark != null },
        )
    }

    private fun List<FlowBox>.keepsItsStart(after: List<FlowBox>): Boolean =
        this == after ||
            isNotEmpty() &&
                after.isNotEmpty() &&
                first().tokens.first == after.first().tokens.first &&
                inOrder() &&
                after.inOrder()

    /** A line that mixes directions doesn't close up in one way, so it is set anew instead. */
    private fun List<FlowBox>.inOrder(): Boolean =
        zipWithNext().all { (one, next) ->
            if (to.rightToLeft) next.right <= one.left else next.left >= one.right
        }

    private infix fun IntRange.overlaps(other: IntRange) =
        first <= other.last && other.first <= last

    private infix fun IntRange.within(other: IntRange) = first in other && last in other

    companion object {
        const val MILLIS = 400
        private const val BEAT = 0.3f
        private const val SQUEEZE = 0.4f
        private const val FIRST_LINE = 0.1f
        private const val RIPPLE = 0.1f
        private const val LAST_RIPPLE = 0.4f
        private const val LINE_OUT = 0.16f
        private const val LINE_IN = 0.3f
        private val OUT = Span(0f, 0.26f)
        private val SLIDE = Span(BEAT, 0.66f)
        private val MARK = Span(BEAT, 0.55f)
        private val FOLLOW = Span(0.5f, 0.85f)
        private val LATE = Span(0.66f, 0.9f)
    }
}
