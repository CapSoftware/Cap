package so.cap.kit

import kotlinx.serialization.json.Json
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class SpeechTest {
    private class Token(
        val bytes: ByteArray,
        val moment: Int,
        val segment: Int = 0,
        val p: Float = 0.9f,
    ) {
        constructor(
            text: String,
            moment: Int,
            segment: Int = 0,
            p: Float = 0.9f,
        ) : this(text.encodeToByteArray(), moment, segment, p)
    }

    private fun tokens(vararg tokens: Token): SpeechTokens {
        var text = ByteArray(0)
        val layout = mutableListOf<Int>()
        for (token in tokens) {
            text += token.bytes
            layout += listOf(text.size, token.moment, token.segment)
        }
        return SpeechTokens(text, layout.toIntArray(), tokens.map { it.p }.toFloatArray())
    }

    @Test
    fun mergesSubwordTokensIntoWordsWithTheirFirstAndLastMoment() {
        val words =
            tokens(
                    Token(" capt", 100),
                    Token("ions", 300),
                    Token(",", 420),
                    Token(" um", 600),
                    Token(" today", 900),
                )
                .words()

        assertEquals(listOf("captions,", "um", "today"), words.map { it.text })
        assertEquals(listOf(0.1, 0.6, 0.9), words.map { it.first })
        assertEquals(listOf(0.3, 0.6, 0.9), words.map { it.last })
    }

    @Test
    fun aTokenTheModelCouldNotPlaceStaysWhereTheLastOneWas() {
        val words = tokens(Token(" one", 500), Token(" two", -1), Token(" three", 900)).words()

        assertEquals(listOf(0.5, 0.5, 0.9), words.map { it.first })
    }

    @Test
    fun startsANewWordAtEachSegment() {
        val words = tokens(Token("Hello", 0, 0), Token("there", 400, 1)).words()

        assertEquals(listOf("Hello", "there"), words.map { it.text })
    }

    @Test
    fun aSymbolThatOpensAWordStartsANewWord() {
        val words =
            tokens(
                    Token(" um", 100),
                    Token(" costs", 400),
                    Token(" $", 720),
                    Token("5", 750),
                )
                .words()

        assertEquals(listOf("um", "costs", "$5"), words.map { it.text })
        assertEquals(0.75, words[2].first, 1e-9)
    }

    @Test
    fun keepsCharactersSplitAcrossTokens() {
        val accent = "é".encodeToByteArray()
        val words =
            tokens(
                    Token(" caf", 0),
                    Token(byteArrayOf(accent[0]), 100),
                    Token(byteArrayOf(accent[1]), 150),
                )
                .words()

        assertEquals(listOf("café"), words.map { it.text })
    }

    @Test
    fun eachTokenIsAWordInALanguageWithoutSpaces() {
        assertEquals(
            listOf("今日", "は", "天気"),
            tokens(Token("今日", 100), Token("は", 300), Token("天気", 500)).words().map { it.text },
        )
        assertEquals(
            listOf("สวัสดี", "ครับ"),
            tokens(Token("สวัสดี", 100), Token("ครับ", 500)).words().map { it.text },
        )
    }

    @Test
    fun aCharacterSplitAcrossTokensStaysWholeWithoutSpaces() {
        val sky = "天".encodeToByteArray()
        val words =
            tokens(
                    Token(sky.copyOfRange(0, 2), 100),
                    Token(sky.copyOfRange(2, 3), 100),
                    Token("気。", 300),
                )
                .words()

        assertEquals(listOf("天", "気。"), words.map { it.text })
    }

    @Test
    fun dropsAnnotationsAndPunctuationOnlyWords() {
        val words =
            tokens(
                    Token(" [", 0),
                    Token("BL", 0),
                    Token("ANK", 0),
                    Token("_AUDIO", 0),
                    Token("]", 0),
                    Token(" -", 100),
                    Token(" right", 200),
                    Token(" (laughs)", 600),
                )
                .words()

        assertEquals(listOf("right"), words.map { it.text })
    }

    @Test
    fun confidenceIsTheLowestSpokenTokenProbability() {
        val words =
            tokens(
                    Token(" capt", 0, p = 0.8f),
                    Token("ions", 200, p = 0.4f),
                    Token(".", 400, p = 0.1f),
                )
                .words()

        assertEquals(0.4, words.single().confidence, 1e-6)
    }

    @Test(expected = IllegalArgumentException::class)
    fun rejectsTextBoundsPastTheEnd() {
        SpeechTokens(ByteArray(3), intArrayOf(4, 0, 0), floatArrayOf(1f))
    }

    @Test(expected = IllegalArgumentException::class)
    fun rejectsTextBoundsThatGoBackwards() {
        SpeechTokens(ByteArray(4), intArrayOf(3, 0, 0, 2, 0, 0), floatArrayOf(1f, 1f))
    }

    @Test(expected = IllegalArgumentException::class)
    fun rejectsALayoutThatDoesNotMatchTheTokenCount() {
        SpeechTokens(ByteArray(4), intArrayOf(3, 0), floatArrayOf(1f))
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
