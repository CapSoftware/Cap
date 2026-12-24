package so.cap.mobile.features.studio

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import so.cap.kit.EditRange
import so.cap.kit.SpokenPage
import so.cap.kit.SpokenWord
import so.cap.kit.StudioProject
import so.cap.kit.StudioRecording
import so.cap.kit.StudioTrack
import so.cap.mobile.app.ModelClock

class WordsModelTest {
    private val clock = ModelClock()
    private val editor =
        StudioEditorModel(
            StudioProject("p", "T", 0, StudioRecording(12.0, StudioTrack(1080, 2340))),
            clock.scope,
        ) {}

    private val said =
        listOf(
            word("Um,", 0.5, 0.8),
            word("open", 1.0, 1.4),
            word("cap", 1.5, 1.9),
            word("uh", 2.1, 2.4),
            word("then", 5.0, 5.3),
            word("cap", 5.4, 5.8),
            word("stops.", 5.9, 6.5),
        )

    private fun word(text: String, start: Double, end: Double) = SpokenWord(text, start, end, 0.9)

    private fun page() =
        SpokenPage.build(
            said,
            listOf(EditRange(2.6, 4.8)),
            12.0,
            fixes = editor.history.current.wordFixes,
        )

    private fun words() = WordsModel(editor).also { it.show(page()) }

    private fun WordsModel.cutWords() =
        page.tokens.filterIndexed { index, _ -> gone[index] }.map { it.text }

    @Test
    fun fillerWordsAreCutInOneStepAndComeBackInOne() {
        val words = words()
        assertEquals(2, words.fillers.size)

        words.pick(WordsModel.Suggestion.FILLERS)
        words.cut()

        assertEquals(listOf("Um,", "uh"), words.cutWords())
        assertTrue(words.fillers.isEmpty())
        assertEquals(2, words.cutFillers.size)

        words.restore(WordsModel.Suggestion.FILLERS)
        assertEquals(emptyList<String>(), words.cutWords())
        assertTrue(words.cutFillers.isEmpty())
        assertEquals(12.0, editor.timeline.outputDuration, 0.0)
    }

    @Test
    fun cuttingEverythingIsNeverOffered() {
        val words = WordsModel(editor)
        words.show(SpokenPage.build(emptyList(), listOf(EditRange(0.0, 12.0)), 12.0))
        assertTrue(words.page.isSilent)
        assertTrue(words.pauses.isEmpty())

        words.show(SpokenPage.build(emptyList(), listOf(EditRange(0.0, 9.0)), 12.0))
        assertEquals(1, words.pauses.size)
        words.pick(WordsModel.Suggestion.PAUSES)
        assertTrue(words.seconds > 0)
    }

    @Test
    fun aTapLeavesAFillerIn() {
        val words = words()
        words.pick(WordsModel.Suggestion.FILLERS)

        assertTrue(words.toggle(0))
        assertFalse(words.toggle(1))
        words.cut()

        assertEquals(listOf("uh"), words.cutWords())
    }

    @Test
    fun aSelectionIsCutAndItsMarkBringsItBack() {
        val words = words()
        words.select(1..2)
        assertEquals(2, words.pickedWords)
        assertNull(words.single)

        words.cut()
        assertEquals(listOf("open", "cap"), words.cutWords())
        assertNull(words.selection)

        words.restore(2)
        assertEquals(emptyList<String>(), words.cutWords())
        assertEquals(listOf(EditRange(0.0, 12.0)), editor.timeline.clips)
    }

    @Test
    fun hearingACutLeavesThePageAsItWas() {
        val words = words()
        words.select(1..2)

        words.hear()
        assertTrue(editor.isTrying)
        assertEquals(emptyList<String>(), words.cutWords())

        words.select(1..1)
        assertFalse(editor.isTrying)
    }

    @Test
    fun aFixedWordIsReadAgainWhereItWasSaid() {
        val words = words()
        words.select(2..2)
        words.beginFix()
        words.fix("Cap", everywhere = true)

        words.show(page())

        assertEquals(listOf("Cap", "Cap"), listOf(2, 6).map { words.page.tokens[it].text })
        assertNull(words.fixing)
        editor.undo()
        assertTrue(editor.history.current.wordFixes.isEmpty())
    }

    @Test
    fun searchStartsAtThePlayheadAndGoesRound() {
        val words = words()
        editor.seek(5.0)

        words.search("CAP")
        assertEquals(1, words.match)
        words.nextMatch(1)
        assertEquals(2..2, words.found)
        words.nextMatch(-1)
        assertEquals(6..6, words.found)

        words.search(null)
        assertNull(words.found)
    }

    @Test
    fun everythingCannotBeCut() {
        val words = WordsModel(editor)
        words.show(SpokenPage.build(listOf(word("Hello", 0.0, 12.0)), emptyList(), 12.0))
        words.select(0..0)
        assertEquals(0.0, words.seconds, 0.0)

        words.cut()

        assertFalse(editor.canUndo)
    }

    @Test
    fun onlyFillersCutOnTheirOwnComeBackTogether() {
        val words = words()
        words.select(2..3)
        words.cut()
        words.select(0..0)
        words.cut()

        words.restore(WordsModel.Suggestion.FILLERS)

        assertEquals(listOf("cap", "uh"), words.cutWords())
    }
}
