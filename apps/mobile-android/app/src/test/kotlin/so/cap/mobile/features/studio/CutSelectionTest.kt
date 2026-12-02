package so.cap.mobile.features.studio

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import so.cap.kit.Cut
import so.cap.kit.CutKind

class CutSelectionTest {
    private val pause = Cut(1.0, 3.0, CutKind.SILENCE, "", remove = true)
    private val um = Cut(5.0, 5.4, CutKind.FILLER, "um", remove = false)
    private val uh = Cut(8.0, 8.0, CutKind.FILLER, "uh", remove = false, uncertain = true)

    @Test
    fun pausesStartChosenAndFillersStartAsSuggestions() {
        val selection = CutSelection(listOf(pause, um, uh))

        assertEquals(listOf(pause), selection.applied)
        assertEquals(2.0, selection.removedSeconds, 1e-9)
    }

    @Test
    fun aCutWithUncertainTimingIsNeverApplied() {
        val selection = CutSelection(listOf(pause, um, uh))

        selection.toggle(CutKind.FILLER)
        selection.choose(2, true)

        assertTrue(selection.isChosen(1))
        assertFalse(selection.isChosen(2))
        assertTrue(selection.allChosen(CutKind.FILLER))
        assertEquals(listOf(pause, um), selection.applied)

        selection.toggle(CutKind.FILLER)

        assertEquals(listOf(pause), selection.applied)
    }

    @Test
    fun overlappingChosenCutsAreCountedOnce() {
        val inside = Cut(2.0, 2.5, CutKind.FILLER, "um", remove = false)
        val selection = CutSelection(listOf(pause, inside))

        selection.choose(1, true)

        assertEquals(2.0, selection.removedSeconds, 1e-9)
    }
}
