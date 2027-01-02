package so.cap.kit

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class WordTimingTest {
    private fun heard(text: String, first: Double, last: Double = first) =
        HeardWord(text, first, last, 0.9)

    @Test
    fun wordsEndAndBeginAtTheSilenceBetweenThem() {
        val sound = sound(3.0, 0.5 to 1.0, 1.4 to 2.0)

        val words = WordTiming.align(listOf(heard("one", 0.65), heard("two", 1.55)), sound)

        assertEquals(listOf(0.5, 1.4), words.map { it.start }.map(::round))
        assertEquals(listOf(1.0, 2.0), words.map { it.end }.map(::round))
    }

    @Test
    fun aLongPauseBelongsToNeitherWord() {
        val sound = sound(12.0, 0.2 to 0.8, 9.0 to 9.5)

        val words = WordTiming.align(listOf(heard("before", 0.3), heard("after", 9.1)), sound)

        assertEquals(0.8, words[0].end, 0.011)
        assertEquals(9.0, words[1].start, 0.011)
    }

    @Test
    fun wordsThatRunTogetherMeetAtOnePointBeforeTheNextOne() {
        val sound = sound(2.0, 0.2 to 1.8)

        val words = WordTiming.align(listOf(heard("run", 0.4), heard("on", 1.0)), sound)

        assertEquals(words[0].end, words[1].start, 0.0)
        assertTrue(words.toString(), words[1].start in 0.8..0.98)
    }

    @Test
    fun wordsHeardAtOneMomentKeepNoLengthInsteadOfAMadeUpOne() {
        val sound = sound(2.0, 0.2 to 1.8)

        val words =
            WordTiming.align(listOf(heard("a", 0.5), heard("b", 0.5), heard("c", 1.2)), sound)

        assertEquals(0.0, words[1].start - words[0].end, 0.0)
        assertTrue(words.toString(), words[0].end <= 0.5)
        assertTrue(words.toString(), words.zipWithNext().all { (a, b) -> a.end <= b.start })
    }

    @Test
    fun everyWordStaysInsideItsPiece() {
        val sound = sound(6.0, 0.0 to 6.0)

        val words = WordTiming.align(listOf(heard("in", 2.2), heard("side", 3.9)), sound, 2.0, 4.0)

        assertEquals(2.0, words.first().start, 1e-9)
        assertEquals(4.0, words.last().end, 1e-9)
    }

    @Test
    fun nothingHeardIsNoWords() {
        assertEquals(emptyList<SpokenWord>(), WordTiming.align(emptyList(), sound(1.0)))
    }

    private fun round(value: Double) = Math.round(value * 100) / 100.0
}
