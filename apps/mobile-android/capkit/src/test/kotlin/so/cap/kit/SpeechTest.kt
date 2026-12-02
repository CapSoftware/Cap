package so.cap.kit

import kotlinx.serialization.json.Json
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class SpeechTest {
    private class Token(
        val bytes: ByteArray,
        val start: Int,
        val end: Int,
        val segment: Int = 0,
        val p: Float = 0.9f,
    ) {
        constructor(
            text: String,
            start: Int,
            end: Int,
            segment: Int = 0,
            p: Float = 0.9f,
        ) : this(text.encodeToByteArray(), start, end, segment, p)
    }

    private fun tokens(vararg tokens: Token): SpeechTokens {
        var text = ByteArray(0)
        val layout = mutableListOf<Int>()
        for (token in tokens) {
            text += token.bytes
            layout += listOf(text.size, token.start, token.end, token.segment)
        }
        return SpeechTokens(text, layout.toIntArray(), tokens.map { it.p }.toFloatArray())
    }

    @Test
    fun mergesSubwordTokensIntoTimedWords() {
        val words =
            tokens(
                    Token(" capt", 0, 200),
                    Token("ions", 200, 400),
                    Token(",", 400, 400),
                    Token(" um", 500, 700),
                    Token(" today", 800, 1100),
                )
                .words()

        assertEquals(listOf("captions,", "um", "today"), words.map { it.text })
        assertEquals(0.0, words[0].start, 1e-9)
        assertEquals(0.4, words[0].end, 1e-9)
        assertEquals(0.5, words[1].start, 1e-9)
        assertEquals(0.7, words[1].end, 1e-9)
        assertEquals(listOf(false, true, false), words.map { it.filler })
    }

    @Test
    fun startsANewWordAtEachSegment() {
        val words = tokens(Token("Hello", 0, 300, 0), Token("there", 400, 700, 1)).words()

        assertEquals(listOf("Hello", "there"), words.map { it.text })
    }

    @Test
    fun aSymbolThatOpensAWordStartsANewWord() {
        val words =
            tokens(
                    Token(" um", 0, 300),
                    Token(" costs", 300, 600),
                    Token(" $", 700, 750),
                    Token("5", 750, 1000),
                )
                .words()

        assertEquals(listOf("um", "costs", "$5"), words.map { it.text })
        assertEquals(listOf(true, false, false), words.map { it.filler })
        assertEquals(0.75, words[2].start, 1e-9)
    }

    @Test
    fun keepsCharactersSplitAcrossTokens() {
        val accent = "é".encodeToByteArray()
        val words =
            tokens(
                    Token(" caf", 0, 100),
                    Token(byteArrayOf(accent[0]), 100, 150),
                    Token(byteArrayOf(accent[1]), 150, 200),
                )
                .words()

        assertEquals(listOf("café"), words.map { it.text })
    }

    @Test
    fun dropsAnnotationsAndPunctuationOnlyWords() {
        val words =
            tokens(
                    Token(" [", 0, 0),
                    Token("BL", 0, 0),
                    Token("ANK", 0, 0),
                    Token("_AUDIO", 0, 0),
                    Token("]", 0, 0),
                    Token(" -", 100, 100),
                    Token(" right", 200, 500),
                    Token(" (laughs)", 600, 900),
                )
                .words()

        assertEquals(listOf("right"), words.map { it.text })
    }

    @Test
    fun confidenceIsTheLowestSpokenTokenProbability() {
        val words =
            tokens(
                    Token(" capt", 0, 200, p = 0.8f),
                    Token("ions", 200, 400, p = 0.4f),
                    Token(".", 400, 400, p = 0.1f),
                )
                .words()

        assertEquals(0.4, words.single().confidence, 1e-6)
    }

    @Test(expected = IllegalArgumentException::class)
    fun rejectsTextBoundsPastTheEnd() {
        SpeechTokens(ByteArray(3), intArrayOf(4, 0, 0, 0), floatArrayOf(1f))
    }

    @Test(expected = IllegalArgumentException::class)
    fun rejectsTextBoundsThatGoBackwards() {
        SpeechTokens(ByteArray(4), intArrayOf(3, 0, 0, 0, 2, 0, 0, 0), floatArrayOf(1f, 1f))
    }

    @Test(expected = IllegalArgumentException::class)
    fun rejectsALayoutThatDoesNotMatchTheTokenCount() {
        SpeechTokens(ByteArray(4), intArrayOf(3, 0, 0), floatArrayOf(1f))
    }

    @Test
    fun recognisesHesitationFillers() {
        assertTrue(Fillers.isFiller("Um,"))
        assertTrue(Fillers.isFiller("UH."))
        assertTrue(Fillers.isFiller("erm"))
        assertTrue(Fillers.isFiller("Hmm..."))
        assertFalse(Fillers.isFiller("like"))
        assertFalse(Fillers.isFiller("umbrella"))
        assertFalse(Fillers.isFiller("a"))
    }

    @Test
    fun transcriptRoundTripsThroughJson() {
        val transcript =
            Transcript(
                "whisper.cpp",
                "tiny.en-q5_1",
                "en",
                listOf(SpokenWord("Um,", 0.5, 0.7, 0.6)),
            )

        val decoded = Json.decodeFromString<Transcript>(Json.encodeToString(transcript))

        assertEquals(transcript, decoded)
        assertTrue(decoded.words.single().filler)
        assertEquals("Um,", decoded.text)
    }
}
