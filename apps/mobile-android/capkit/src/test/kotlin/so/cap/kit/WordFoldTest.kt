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

    private fun check(what: String, from: WordFlow, to: WordFlow) {
        val fold = WordFold(from, to)
        for (time in steps) {
            val shown = fold.at(time)
            val lines = fold.lines(time)
            for (line in shown.groupBy { it.box.line }.values) {
                line
                    .sortedBy { it.box.left }
                    .zipWithNext { one, next ->
                        assertTrue(
                            "$what at $time: $one over $next",
                            one.box.right <= next.box.left + 0.01f,
                        )
                    }
                assertTrue("$what at $time", line.first().box.line + 1 <= lines + 0.01f)
            }
        }
    }

    @Test
    fun noTwoWordsEverShareAPlace() {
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
    fun aLineNeverShowsARaggedStart() {
        val words =
            "um hello everyone so uh today I want to show you the new um the new share page it loads"
                .split(" ")
        val fold = WordFold(lay(words, emptySet()), lay(words, setOf(0, 4, 13)))

        for (time in steps) {
            for (line in fold.at(time).groupBy { it.box.line }.values) {
                val solid = line.filter { it.alpha > 0.5f }
                if (solid.size > 1) assertTrue("$time", solid.minOf { it.box.left } <= 34f)
            }
        }
    }

    @Test
    fun theParagraphIsNeverEmptyWhileItIsSetAnew() {
        val words = List(60) { english[it % english.size] }
        val fold = WordFold(lay(words, emptySet()), lay(words, setOf(0, 1, 2)))

        for (time in steps) {
            val lines = fold.at(time).groupBy { it.box.line }.values
            assertTrue("$time", lines.count { line -> line.any { it.alpha > 0.6f } } >= 3)
        }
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
}
