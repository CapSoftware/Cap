package so.cap.kit

import java.util.TreeSet
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class ScrubPlanTest {
    private val second = FilmstripPlan.SLOTS_PER_SECOND

    private fun slots(vararg seconds: Double) = TreeSet(seconds.map { FilmstripPlan.slot(it, 1) })

    private fun groupOf(slot: Int) = slot / (2 * second) * 2_000_000L

    private val keys = (0..60 step 2).map { it * second }.toSet()

    private fun next(at: Double, duration: Double = 60.0, has: (Int) -> Boolean) =
        ScrubPlan.next(duration, at, has, ::groupOf)

    @Test
    fun theNearestPictureIsTaken() {
        val there = slots(1.0, 1.0625, 1.125)
        assertEquals(slots(1.0625).first(), ScrubPlan.best(there, 1.07, shown = 1.0))
        assertEquals(slots(1.125).first(), ScrubPlan.best(there, 1.1, shown = 1.0))
    }

    @Test
    fun aPictureNeverOvertakesAFingerThatMovesForward() {
        val there = slots(1.0, 3.0)
        assertEquals(slots(1.0).first(), ScrubPlan.best(there, 2.8, shown = 1.0))
    }

    @Test
    fun onTheWayBackTheNextOneAheadWillDo() {
        val there = slots(1.0, 3.0)
        assertEquals(slots(3.0).first(), ScrubPlan.best(there, 2.8, shown = 5.0))
        assertEquals(slots(1.0).first(), ScrubPlan.best(there, 1.6, shown = 5.0))
    }

    @Test
    fun thereMayBeNoneYet() {
        assertNull(ScrubPlan.best(slots(), 2.0, shown = 0.0))
        assertNull(ScrubPlan.best(slots(3.0), 2.0, shown = 0.0))
    }

    @Test
    fun theKeyFramesAroundTheHandComeFirst() {
        val read = checkNotNull(next(30.0) { false })
        assertTrue(read.areKeys)
        assertEquals((22..36 step 2).map { it * second }, read.slots)
    }

    @Test
    fun thenTheWholeGroupUnderTheHand() {
        val read = checkNotNull(next(5.0) { it in keys })
        assertFalse(read.areKeys)
        val group = 4 * second until 6 * second step ScrubPlan.STEP
        assertEquals(group.drop(1), read.slots)
    }

    @Test
    fun theGroupsNearestTheHandComeNext() {
        val there = keys + (4 * second until 6 * second)
        val read = checkNotNull(next(5.5) { it in there })
        assertEquals(6 * second + ScrubPlan.STEP, read.slots.first())
    }

    @Test
    fun nothingFarFromTheHandOrPastTheEndIsRead() {
        val read = mutableSetOf<Int>()
        while (true) read += (next(39.0, 40.0) { it in read || it in keys } ?: break).slots
        assertEquals(27 * second, read.min())
        assertEquals(40 * second - ScrubPlan.STEP, read.max())
    }

    @Test
    fun lessIsReadForSomebodyWhoOnlyLooks() {
        val read = mutableSetOf<Int>()
        while (true) {
            read +=
                (ScrubPlan.next(
                        60.0,
                        30.0,
                        { it in read || it in keys },
                        ::groupOf,
                        ScrubPlan.FIRST_REACH,
                    ) ?: break)
                    .slots
        }
        assertEquals(26 * second + ScrubPlan.STEP, read.min())
        assertEquals(34 * second - ScrubPlan.STEP, read.max())
    }
}
