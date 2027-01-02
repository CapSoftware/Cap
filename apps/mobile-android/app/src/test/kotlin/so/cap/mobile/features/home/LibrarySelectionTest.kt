package so.cap.mobile.features.home

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class LibrarySelectionTest {
    private val order = listOf("a", "b", "c", "d", "e")
    private val selection = LibrarySelection()

    @Test
    fun sweepingAddsEverythingBetweenTheTwoEndsAndGivesItBackOnTheWayHome() {
        selection.startSweep("b")
        assertTrue(selection.sweepTo("d", order))
        assertEquals(setOf("b", "c", "d"), selection.ids)

        selection.sweepTo("a", order)
        assertEquals(setOf("a", "b"), selection.ids)

        assertFalse(selection.sweepTo("a", order))
        selection.endSweep()
        assertFalse(selection.sweepTo("e", order))
        assertEquals(setOf("a", "b"), selection.ids)
    }

    @Test
    fun sweepingKeepsWhatWasChosenBefore() {
        selection.toggle("e")
        selection.startSweep("a")
        selection.sweepTo("b", order)

        assertEquals(setOf("e", "a", "b"), selection.ids)
    }

    @Test
    fun sweepingFromAChosenCapTakesCapsAway() {
        selection.selectAll(order)
        selection.startSweep("b")
        selection.sweepTo("d", order)

        assertEquals(setOf("a", "e"), selection.ids)
    }

    @Test
    fun choosingStaysOnUntilItIsEnded() {
        selection.begin()
        assertTrue(selection.isActive)
        selection.toggle("a")
        selection.toggle("a")
        assertTrue(selection.isActive)

        selection.clear()
        assertFalse(selection.isActive)
    }

    @Test
    fun capsThatLeftTheLibraryAreNoLongerCounted() {
        selection.selectAll(order)
        selection.keepOnly(setOf("a", "c", "x"))

        assertEquals(setOf("a", "c"), selection.ids)
    }
}
