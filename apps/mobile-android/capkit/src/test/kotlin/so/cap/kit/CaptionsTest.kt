package so.cap.kit

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class CaptionsTest {
    private fun words(vararg spoken: Pair<String, Double>, length: Double = 0.3): List<SpokenWord> =
        spoken.map { (text, start) ->
            SpokenWord(text, start, start + length, 0.9)
        }

    private fun CaptionPage.text(): List<String> = lines.map { line ->
        line.joinToString(" ") { it.text }
    }

    @Test
    fun breaksLinesByLengthAndPagesByLineCount() {
        val spoken = words(*Array(10) { "word$it" to it * 0.4 })

        val pages = CaptionTrack(spoken, EditTimeline(10.0), lineLength = 12, lines = 2).pages

        assertEquals(listOf("word0 word1", "word2 word3"), pages[0].text())
        assertEquals(listOf("word4 word5", "word6 word7"), pages[1].text())
        assertEquals(3, pages.size)
    }

    @Test
    fun aPauseStartsANewPage() {
        val pages =
            CaptionTrack(words("Hello" to 0.0, "there" to 0.4, "friend" to 2.0), EditTimeline(10.0))
                .pages

        assertEquals(listOf(listOf("Hello there"), listOf("friend")), pages.map { it.text() })
    }

    @Test
    fun aSentenceEndStartsANewPage() {
        val pages =
            CaptionTrack(
                    words("One" to 0.0, "two" to 0.4, "three." to 0.8, "Four" to 1.2),
                    EditTimeline(10.0),
                )
                .pages

        assertEquals(listOf(listOf("One two three."), listOf("Four")), pages.map { it.text() })
    }

    @Test
    fun highlightsTheWordBeingSpoken() {
        val track =
            CaptionTrack(words("Hello" to 1.0, "there" to 1.4, "friend" to 1.8), EditTimeline(10.0))

        assertNull(track.at(0.9))
        assertEquals(0, track.at(1.0)!!.active)
        assertEquals(1, track.at(1.5)!!.active)
        assertEquals(2, track.at(2.2)!!.active)
        assertEquals(2, track.at(2.4)!!.active)
        assertNull(track.at(2.5))
    }

    @Test
    fun aWordWithNoDurationStaysOnScreenUntilTheNextWordStarts() {
        val words = listOf(SpokenWord("So", 1.0, 1.0, 0.9), SpokenWord("then", 1.3, 1.6, 0.9))

        val frame = checkNotNull(CaptionTrack(words, EditTimeline(10.0)).at(1.25))

        assertEquals("So", frame.page.words[frame.active].text)
    }

    @Test
    fun aWordWithNoDurationDoesNotBridgeAPause() {
        val words =
            listOf(
                SpokenWord("so", 33.0, 33.4, 0.9),
                SpokenWord("um", 34.0, 34.0, 0.5),
                SpokenWord("anyway", 40.0, 40.3, 0.9),
            )

        assertNull(CaptionTrack(words, EditTimeline(60.0)).at(37.0))
    }

    @Test
    fun aPageHoldsUntilTheNextPageButNotPastIt() {
        val track = CaptionTrack(words("Hello" to 0.0, "again" to 1.2), EditTimeline(10.0))

        assertEquals("Hello", track.at(0.5)!!.page.words.single().text)
        assertEquals("Hello", track.at(0.69)!!.page.words.single().text)
        assertNull(track.at(0.71))
        assertEquals("again", track.at(1.2)!!.page.words.single().text)
    }

    @Test
    fun wordsFollowTheEditAndCutWordsDisappear() {
        val timeline = EditTimeline(10.0, listOf(EditRange(0.0, 2.0), EditRange(3.0, 6.0)))
        val track = CaptionTrack(words("kept" to 1.0, "um" to 2.3, "later" to 3.5), timeline)

        assertEquals(listOf("kept", "later"), track.pages.flatMap { it.words }.map { it.text })
        val later = track.pages.flatMap { it.words }.last()
        assertEquals(2.5, later.start, 1e-9)
        assertEquals(2.8, later.end, 1e-9)
    }

    @Test
    fun noWordsMeansNoCaptions() {
        assertNull(CaptionTrack(emptyList(), EditTimeline(10.0)).at(1.0))
    }

    @Test
    fun projectsSavedBeforeCaptionsStillLoad() {
        val project =
            CapJson.json.decodeFromString<StudioProject>(
                """{"id":"p","title":"t","createdAt":1,"recording":{"duration":3.0,"screen":{"width":10,"height":20}}}"""
            )

        assertEquals(CaptionSettings(), project.captions)
        val styled =
            project.copy(captions = CaptionSettings(enabled = true, style = CaptionStyle.BOLD))
        assertEquals(
            styled,
            CapJson.json.decodeFromString<StudioProject>(CapJson.json.encodeToString(styled)),
        )
    }
}
