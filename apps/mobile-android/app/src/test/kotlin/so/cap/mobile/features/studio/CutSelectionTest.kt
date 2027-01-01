package so.cap.mobile.features.studio

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import so.cap.kit.Cut
import so.cap.kit.CutKind

class CutSelectionTest {
    private val pause = Cut(1.0, 3.0, CutKind.SILENCE, "", remove = true)
    private val um = Cut(5.0, 5.4, CutKind.FILLER, "um", remove = true)
    private val uh = Cut(8.0, 8.0, CutKind.FILLER, "uh", remove = false, uncertain = true)

    @Test
    fun suggestedCutsStartChosen() {
        val selection = CutSelection(listOf(pause, um, uh))

        assertTrue(selection.isChosen(0))
        assertTrue(selection.isChosen(1))
        assertFalse(selection.isChosen(2))
        assertEquals(listOf(pause, um), selection.applied)
        assertEquals(2.4, selection.removedSeconds, 1e-9)
    }

    @Test
    fun aCutWithUncertainTimingIsNeverApplied() {
        val selection = CutSelection(listOf(pause, um, uh))

        selection.choose(2, true)

        assertFalse(selection.isChosen(2))
        assertEquals(listOf(pause, um), selection.applied)
    }

    @Test
    fun overlappingChosenCutsAreCountedOnce() {
        val inside = Cut(2.0, 2.5, CutKind.FILLER, "um", remove = true)
        val selection = CutSelection(listOf(pause, inside))

        assertEquals(2.0, selection.removedSeconds, 1e-9)
    }
}
