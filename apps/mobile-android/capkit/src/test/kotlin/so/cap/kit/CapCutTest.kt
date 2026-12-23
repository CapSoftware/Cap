package so.cap.kit

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class CapCutTest {
    private val whole = EditTimeline(60.0)
    private val cut = EditTimeline(60.0, listOf(EditRange(0.0, 10.0), EditRange(30.0, 60.0)))

    @Test
    fun startingHereDropsEverythingBefore() {
        assertEquals(listOf(EditRange(5.0, 60.0)), whole.startingAt(5.0)?.clips)
        assertEquals(listOf(EditRange(35.0, 60.0)), cut.startingAt(15.0)?.clips)
        assertNull(whole.startingAt(0.05))
        assertNull(whole.startingAt(59.95))
    }

    @Test
    fun endingHereDropsEverythingAfter() {
        assertEquals(listOf(EditRange(0.0, 5.0)), whole.endingAt(5.0)?.clips)
        assertEquals(
            listOf(EditRange(0.0, 10.0), EditRange(30.0, 35.0)),
            cut.endingAt(15.0)?.clips,
        )
        assertNull(whole.endingAt(59.95))
        assertNull(whole.endingAt(0.05))
    }

    @Test
    fun aSliverNextToTheHandIsDroppedWithTheRest() {
        assertEquals(listOf(EditRange(30.0, 60.0)), cut.startingAt(9.95)?.clips)
        assertEquals(listOf(EditRange(0.0, 10.0)), cut.endingAt(10.05)?.clips)
    }

    @Test
    fun bringingAPartBackJoinsItsNeighbours() {
        assertEquals(whole, cut.bringingBack(EditRange(10.0, 30.0)))
        val ends = EditTimeline(60.0, listOf(EditRange(5.0, 40.0)))
        assertEquals(listOf(EditRange(0.0, 40.0)), ends.bringingBack(EditRange(0.0, 5.0)).clips)
        assertEquals(listOf(EditRange(5.0, 60.0)), ends.bringingBack(EditRange(40.0, 60.0)).clips)
    }

    @Test
    fun aSplitAloneChangesNothing() {
        assertFalse(whole.changesVideo)
        assertFalse(whole.splitting(20.0)!!.changesVideo)
        assertTrue(cut.changesVideo)
    }

    @Test
    fun seamsSitWhereTheVideoJumps() {
        val timeline = EditTimeline(60.0, listOf(EditRange(5.0, 10.0), EditRange(30.0, 50.0)))
        assertEquals(
            listOf(
                CutSeam(0.0, EditRange(0.0, 5.0)),
                CutSeam(5.0, EditRange(10.0, 30.0)),
                CutSeam(25.0, EditRange(50.0, 60.0)),
            ),
            timeline.seams,
        )
    }

    @Test
    fun countsTheMomentsThatLoseTheirTime() {
        assertEquals(0, whole.losing(listOf(0.0, 60.0)))
        assertEquals(1, cut.losing(listOf(3.0, 10.0, 12.0, 30.0)))
    }

    @Test
    fun aRenderIsJudgedByItsLength() {
        assertTrue(rendered(wanted = 40.0, before = 60.0, now = 40.02))
        assertFalse(rendered(wanted = 40.0, before = 60.0, now = 60.0))
        assertTrue(rendered(wanted = 59.7, before = 60.0, now = 59.73))
    }
}
