package so.cap.mobile.features.auth

import org.junit.Assert.assertEquals
import org.junit.Test

class AddressLinesTest {
    private val lines =
        AddressLines(detail = 90, entry = 200, status = 260, statusEnd = 390, actionEnd = 446)

    @Test
    fun aPageThatFitsStaysAtItsTop() {
        assertEquals(0, lines.stop(room = 446, stuck = true))
        assertEquals(0, lines.stop(room = 446, stuck = false))
    }

    @Test
    fun theTitleGoesFirstAndThenTheAddress() {
        assertEquals(90, lines.stop(room = 445, stuck = false))
        assertEquals(90, lines.stop(room = 300, stuck = false))
        assertEquals(200, lines.stop(room = 299, stuck = false))
    }

    @Test
    fun whenStuckTheButtonThatGetsOutIsInViewToo() {
        assertEquals(90, lines.stop(room = 356, stuck = true))
        assertEquals(200, lines.stop(room = 300, stuck = true))
        assertEquals(260, lines.stop(room = 200, stuck = true))
    }
}
