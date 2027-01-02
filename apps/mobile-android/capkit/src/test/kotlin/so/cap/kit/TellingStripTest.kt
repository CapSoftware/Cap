package so.cap.kit

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class TellingStripTest {
    private fun page(vararg text: IntRange, rows: Int = 120) =
        IntArray(rows * TellingStrip.WIDTH) { at ->
            val written = text.any { at / TellingStrip.WIDTH in it }
            if (written && at % 2 == 0) INK else PAPER
        }

    @Test
    fun aPageWithATitleKeepsItsTop() {
        assertNull(TellingStrip.top(page(8..14, 40..110), usual = 5))
    }

    @Test
    fun anEmptyTopGivesWayToTheLogoInTheMiddleOfTheTile() {
        assertEquals(40, TellingStrip.top(page(50..59), usual = 5))
    }

    @Test
    fun oneSmallThingAtTheTopIsNotEnough() {
        assertEquals(60, TellingStrip.top(page(8..9, 60..89), usual = 5))
    }

    @Test
    fun aBlankPageAndAWidePictureStayAsTheyAre() {
        assertNull(TellingStrip.top(page(), usual = 5))
        assertNull(TellingStrip.top(page(20..24, rows = 25), usual = 0))
    }

    private companion object {
        const val INK = 0xFF101010.toInt()
        const val PAPER = 0xFFF8F8FF.toInt()
    }
}
