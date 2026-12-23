package so.cap.kit

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class StartDelayTest {
    @Test
    fun aFingerPositionBecomesAnAngleFromTwelveOClock() {
        assertEquals(0f, StartDelay.degreesAt(0f, -100f), 0.01f)
        assertEquals(90f, StartDelay.degreesAt(100f, 0f), 0.01f)
        assertEquals(-90f, StartDelay.degreesAt(-100f, 0f), 0.01f)
        assertEquals(30f, StartDelay.degreesAt(50f, -86.6f), 0.01f)
    }

    @Test
    fun theHandStaysBetweenTheFirstAllowedStopAndTenSeconds() {
        assertEquals(0f, StartDelay.held(-20f, from = 0), 0f)
        assertEquals(60f, StartDelay.held(140f, from = 0), 0f)
        assertEquals(18f, StartDelay.held(4f, from = 3), 0f)
    }

    @Test
    fun theHandRestsOnTheNearestStop() {
        assertEquals(0, StartDelay.nearest(8f))
        assertEquals(3, StartDelay.nearest(10f))
        assertEquals(5, StartDelay.nearest(30f))
        assertEquals(10, StartDelay.nearest(46f))
        assertEquals(3, StartDelay.nearest(2f, from = 3))
    }

    @Test
    fun aStopPullsTheHandWithoutEverMovingItBackwards() {
        assertEquals(30f, StartDelay.pulled(30f), 0f)
        assertEquals(24f, StartDelay.pulled(24f), 0f)
        assertTrue(StartDelay.pulled(32f) < 31f)
        var previous = -1f
        for (tenth in 0..600) {
            val angle = StartDelay.pulled(tenth / 10f)
            assertTrue("the hand went back at ${tenth / 10f}", angle >= previous - 0.001f)
            previous = angle
        }
    }

    @Test
    fun aStopIsFeltOnceInEachDirection() {
        assertTrue(StartDelay.crossed(16f, 19f))
        assertTrue(StartDelay.crossed(19f, 16f))
        assertTrue(StartDelay.crossed(16f, 18f))
        assertFalse(StartDelay.crossed(18f, 21f))
        assertFalse(StartDelay.crossed(20f, 29f))
    }

    @Test
    fun steppingWalksTheStops() {
        assertEquals(3, StartDelay.step(0, 1))
        assertEquals(5, StartDelay.step(3, 1))
        assertEquals(10, StartDelay.step(10, 1))
        assertEquals(0, StartDelay.step(3, -1))
        assertEquals(3, StartDelay.step(3, -1, from = 3))
    }
}
