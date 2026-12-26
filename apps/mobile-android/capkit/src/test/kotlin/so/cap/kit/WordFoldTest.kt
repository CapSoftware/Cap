package so.cap.kit

import kotlin.random.Random
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class WordFoldTest {
    private val metrics = FlowMetrics(width = 372f, space = 6f, mark = 34f)

    private fun lay(words: List<String>, gone: Set<Int>, pauses: Set<Int> = emptySet()): WordFlow {
        val tokens = words.mapIndexed { index, word ->
            PageToken(
                if (index in pauses) PageToken.Kind.PAUSE else PageToken.Kind.WORD,
                word,
                index.toDouble(),
                index + 0.9,
            )
        }
        return WordFlow.lay(
            tokens,
            words.indices.first..words.indices.last,
            BooleanArray(words.size) { it in gone },
            FloatArray(words.size) { words[it].length * 11f },
            metrics,
        )
    }

    private val english = "a I um so the new want hello today everyone recording library".split(" ")
    private val hebrew = "אני שלום לך כל היום לכולם".split(" ")
    private val steps = (0..80).map { it / 80f }

    private fun FoldedBox.standsFor(other: FoldedBox) =
        box.cut && other.box.tokens.first in box.tokens && other.box.tokens.last in box.tokens

    /** Only a mark and what it stands for may be in the same place. */
    private fun apart(line: List<FoldedBox>): Pair<FoldedBox, FoldedBox>? {
        for ((index, one) in line.withIndex()) for (other in line.drop(index + 1)) {
            if (one.standsFor(other) || other.standsFor(one)) continue
            val shared = minOf(one.box.right, other.box.right) - maxOf(one.box.left, other.box.left)
            if (shared > 0.01f) return one to other
        }
        return null
    }

    private fun check(what: String, from: WordFlow, to: WordFlow) {
        val fold = WordFold(from, to)
        val stay =
            from.boxes
                .filter { !it.cut && to.box(it.tokens.first)?.cut == false }
                .mapTo(mutableSetOf()) { it.tokens.first }
        for (time in steps) {
            val shown = fold.at(time)
            val lines = shown.groupBy { it.box.line }
            for (line in lines.values) apart(line)?.let { error("$what at $time: $it") }
            for (line in lines.values) {
                val edge =
                    if (to.rightToLeft) metrics.width - line.maxOf { it.box.right }
                    else line.minOf { it.box.left }
                assertEquals("$what at $time", 0f, edge, 0.01f)
                assertTrue("$what at $time", line.all { it.box.left >= -OVER })
                assertTrue("$what at $time", line.all { it.box.right <= metrics.width + OVER })
            }
            assertTrue("$what at $time", lines.keys.max() + 1 <= fold.lines(time) + 0.01f)

            val words = shown.filter { !it.box.cut && it.box.tokens.first in stay }
            assertEquals("$what at $time", stay.size, words.size)
            assertEquals(
                "$what at $time",
                stay,
                words.mapTo(mutableSetOf()) { it.box.tokens.first },
            )
            assertTrue("$what at $time", words.all { it.alpha >= WordFold.FAINT - 0.001f })

            for (line in 0 until if (time < WordFold.TURN) from.lines else to.lines) {
                val most = lines[line].orEmpty().maxOfOrNull { it.alpha } ?: 0f
                assertTrue("$what at $time: line $line is $most", most >= WordFold.FAINT - 0.001f)
            }
        }
    }

    @Test
    fun everyWordIsThereOnceAndNoLineIsEverEmpty() {
        val random = Random(7)
        repeat(1_500) { round ->
            val from =
                if (round % 3 == 1) hebrew else if (round % 3 == 2) hebrew + english else english
            val words = List(random.nextInt(3, 60)) { from.random(random) }
            val before = words.indices.filter { random.nextInt(8) == 0 }.toSet()
            val start = random.nextInt(words.size)
            val after =
                when (round % 4) {
                    0 -> before + (start..minOf(words.lastIndex, start + random.nextInt(20)))
                    1 ->
                        before - (start..minOf(words.lastIndex, start + random.nextInt(20))).toSet()
                    2 -> emptySet()
                    else -> words.indices.filter { random.nextInt(4) == 0 }.toSet()
                }
            check("$round $words $before $after", lay(words, before), lay(words, after))
        }
    }

    @Test
    fun itStartsAndEndsAsThePageIsSet() {
        val words =
            "um hello everyone so uh today I want to show you the new um the new page".split(" ")
        val from = lay(words, emptySet())
        val to = lay(words, setOf(0, 4, 13))
        val fold = WordFold(from, to)

        assertEquals(from.boxes, fold.at(0f).map { it.box }.sortedBy { it.tokens.first })
        assertEquals(to.boxes, fold.at(1f).map { it.box }.sortedBy { it.tokens.first })
        assertTrue(fold.at(0f).all { it.alpha == 1f } && fold.at(1f).all { it.alpha == 1f })
        assertEquals(to.lines.toFloat(), fold.lines(1f))
    }

    @Test
    fun theLineOfTheCutClosesUpAndTheRestChangesInOnePiece() {
        val words =
            "um hello everyone so uh today I want to show you the new um the new share page it loads"
                .split(" ")
        val fold = WordFold(lay(words, emptySet()), lay(words, setOf(0, 4, 13)))

        for (time in steps) {
            val shown = fold.at(time)
            val first = shown.filter { it.box.tokens.first in setOf(1, 2, 3, 5) }
            assertTrue("$time", first.all { it.alpha == 1f && it.box.line == 0 })
            for (line in shown.filter { it.box.line > 0 }.groupBy { it.box.line }.values) {
                val alphas = line.mapTo(mutableSetOf()) { it.alpha }
                assertTrue("$time", alphas.size == 1 || line.minBy { it.box.left }.alpha == 1f)
            }
        }
    }

    @Test
    fun aCutLeavesNoHoleWhileItsMarkAppears() {
        val words = List(6) { "today" }
        val from = lay(words, emptySet())
        val to = lay(words, setOf(1))
        for (fold in listOf(WordFold(from, to), WordFold(to, from))) {
            for (time in steps) {
                val shown = fold.at(time)
                assertTrue(
                    "$time",
                    shown.filter { 1 in it.box.tokens }.maxOf { it.alpha } > WordFold.FAINT,
                )
                val line = shown.filter { it.box.line == 0 }.sortedBy { it.box.left }
                line.zipWithNext { one, next ->
                    assertTrue("$time", next.box.left - one.box.right <= metrics.space + 0.01f)
                }
            }
        }
    }

    @Test
    fun theMarkingShrinksWithTheWordsItIsBehind() {
        val words = List(6) { "today" }
        val fold = WordFold(lay(words, emptySet()), lay(words, setOf(1, 2)))

        assertEquals(listOf(FlowBand(0, 61f, 177f)), fold.cutting(0f))
        val later = fold.cutting(0.2f).single()
        assertTrue(later.right - later.left < 116f)
        assertTrue(fold.cutting(1f).isEmpty())
    }

    @Test
    fun wordsBeforeACutStayWhereTheyAre() {
        val words = List(6) { "today" }
        val fold = WordFold(lay(words, emptySet()), lay(words, setOf(3)))

        for (time in steps) {
            val first = fold.at(time).first { it.box.tokens == 1..1 }
            assertEquals(61f, first.box.left)
            assertEquals(1f, first.alpha)
        }
    }

    private companion object {
        /** The margin beside the text is 20. */
        const val OVER = 18f
    }
}
