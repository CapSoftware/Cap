package so.cap.mobile.app

import org.junit.Assert.assertEquals
import org.junit.Test

class LatestCapShortcutTest {
    private val white = -1
    private val black = 0xFF shl 24

    @Test
    fun theIconShowsThePartOfAPageWithSomethingOnIt() {
        val page = IntArray(4 * 12) { if (it / 4 in 7..8) black else white }

        assertEquals(5, busiest(page, width = 4, height = 12))
    }

    @Test
    fun aWidePictureIsLookedThroughFromLeftToRight() {
        val wide = IntArray(4 * 12) { if (it % 12 in 9..11) black else white }

        assertEquals(7, busiest(wide, width = 12, height = 4))
    }

    @Test
    fun aPictureThatIsTheSameEverywhereStartsAtItsBeginning() {
        assertEquals(0, busiest(IntArray(4 * 12) { white }, width = 4, height = 12))
    }
}
