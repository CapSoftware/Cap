package so.cap.mobile.features.auth

import org.junit.Assert.assertEquals
import org.junit.Test

class AddressLinesTest {
    private val lines =
        AddressLines(
            detail = 90,
            entry = 200,
            status = 260,
            statusEnd = 390,
            action = 60,
            actions = 110,
        )

    @Test
    fun aPageThatFitsStaysAtItsTop() {
        assertEquals(0, lines.stop(room = 500, stuck = true))
        assertEquals(0, lines.stop(room = 500, stuck = false))
    }

    @Test
    fun theDetailGoesToKeepEveryActionInView() {
        assertEquals(90, lines.stop(room = 499, stuck = false))
        assertEquals(90, lines.stop(room = 410, stuck = false))
        assertEquals(200, lines.stop(room = 409, stuck = false))
        assertEquals(200, lines.stop(room = 300, stuck = false))
    }

    @Test
    fun theFirstActionStaysWhenThereIsNoRoomForBoth() {
        assertEquals(200, lines.stop(room = 299, stuck = false))
        assertEquals(200, lines.stop(room = 250, stuck = true))
    }

    @Test
    fun withRoomForNoActionTheEntryStaysUntilThePersonIsStuck() {
        assertEquals(200, lines.stop(room = 249, stuck = false))
        assertEquals(260, lines.stop(room = 249, stuck = true))
    }
}
