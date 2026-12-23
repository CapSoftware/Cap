package so.cap.kit

import kotlin.math.abs
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class RemainingTimeTest {
    @Test
    fun saysNothingUntilItHasSeenEnough() {
        val time = RemainingTime()

        assertNull(time.at(0.0, 0.0))
        assertNull(time.at(2.0, 0.0))
        assertNull(time.at(2.1, 0.01))
        assertNull(time.at(2.5, 0.05))
        assertNotNull(time.at(3.8, 0.12))
    }

    @Test
    fun countsDownWithTheClockWhileTheWorkIsUneven() {
        val time = RemainingTime()
        val shown =
            (0..95).mapNotNull { tenth ->
                val wobble = if (tenth % 2 == 0) 0.006 else -0.006
                time.at(tenth * 0.5, tenth / 100.0 + wobble)
            }

        shown.drop(8).zipWithNext { before, after -> assertEquals(0.5, before - after, 0.0001) }
        assertTrue(abs(shown.last() - 2.5) < 3)
    }

    @Test
    fun followsWorkThatBecomesMuchSlower() {
        val time = RemainingTime()
        for (second in 0..10) time.at(second.toDouble(), second * 0.05)
        var left: Double? = null
        for (second in 1..30) left = time.at(10.0 + second, 0.5 + second * 0.005)

        assertEquals(70.0, checkNotNull(left), 20.0)
    }

    @Test
    fun aShortStallLateOnBarelyMovesIt() {
        val time = RemainingTime()
        var before = 0.0
        for (second in 0..60) before = time.at(second.toDouble(), second * 0.01) ?: before
        var after = 0.0
        for (second in 1..8) after = checkNotNull(time.at(60.0 + second, 0.6))

        assertEquals(40.0, before, 3.0)
        assertTrue("$after", after <= before + 8)
    }

    @Test
    fun neverGoesBelowZero() {
        val time = RemainingTime()
        for (second in 0..9) time.at(second.toDouble(), second * 0.1)

        assertTrue(checkNotNull(time.at(11.5, 0.99)) >= 0)
    }
}
