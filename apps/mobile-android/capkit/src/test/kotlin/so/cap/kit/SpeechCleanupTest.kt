package so.cap.kit

import org.junit.Assert.assertEquals
import org.junit.Test

class SpeechCleanupTest {
    private fun word(text: String, start: Double, end: Double) = SpokenWord(text, start, end, 0.9)

    @Test
    fun aRepeatedPhraseWhoseFirstCopyHasNoDurationIsCollapsed() {
        val real =
            listOf(
                word("So", 29.0, 29.18),
                word("you", 29.18, 29.32),
                word("can", 29.32, 29.5),
                word("get", 29.5, 29.7),
                word("a", 29.7, 29.78),
                word("link.", 29.78, 30.2),
            )
        val words =
            listOf(word("Okay.", 27.4, 28.1)) +
                listOf(
                    word("So", 29.0, 29.0),
                    word("you", 29.0, 29.0),
                    word("can", 29.0, 29.0),
                    word("get...", 29.0, 29.0),
                ) +
                real

        assertEquals(listOf(word("Okay.", 27.4, 28.1)) + real, SpeechCleanup.collapseRepeats(words))
    }

    @Test
    fun aRealRepeatWithTimingsIsKept() {
        val words =
            listOf(
                word("I", 1.0, 1.1),
                word("think", 1.1, 1.4),
                word("I", 1.5, 1.6),
                word("think", 1.6, 1.9),
                word("so.", 1.9, 2.2),
            )

        assertEquals(words, SpeechCleanup.collapseRepeats(words))
    }

    @Test
    fun aLoneWordWithNoDurationIsKept() {
        val words =
            listOf(
                word("button,", 17.14, 17.43),
                word("it", 17.71, 17.71),
                word("adds", 17.75, 18.01),
                word("uh,", 18.56, 18.56),
                word("uh,", 18.6, 18.72),
            )

        assertEquals(words, SpeechCleanup.collapseRepeats(words))
    }

    @Test
    fun tokensComeOutWithoutTheDuplicatedPhrase() {
        val text = " So you So you can".encodeToByteArray()
        val ends = listOf(3, 7, 10, 14, 18)
        val times = listOf(2900 to 2900, 2900 to 2900, 2900 to 2920, 2920 to 2940, 2940 to 2960)
        val layout = ends.indices.flatMap { listOf(ends[it], times[it].first, times[it].second, 0) }
        val tokens = SpeechTokens(text, layout.toIntArray(), FloatArray(5) { 0.9f })

        assertEquals(listOf("So", "you", "can"), tokens.words().map { it.text })
    }
}
