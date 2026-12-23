package so.cap.media

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class CaptureGovernorTest {
    private val governor = CaptureGovernor()
    private var now = 0L

    private fun run(millis: Long, latencyMillis: Long) {
        val until = now + millis * 1_000
        while (now < until) {
            now += 16_667
            governor.encoded(latencyMillis * 1_000, now)
        }
    }

    @Test
    fun anEncoderThatKeepsUpIsLeftAlone() {
        run(60_000, 60)
        assertEquals(1.0, governor.step.bitrate, 0.0)
        assertEquals(1, governor.step.divisor)
    }

    @Test
    fun aSingleSlowFrameChangesNothing() {
        assertFalse(governor.encoded(900_000, 1))
        assertFalse(governor.encoded(20_000, 16_668))
        run(5_000, 20)
        assertEquals(1.0, governor.step.bitrate, 0.0)
    }

    @Test
    fun bitrateGoesBeforeTheFrameRate() {
        run(1_000, 400)
        assertTrue(governor.step.bitrate < 1.0)
        assertEquals(1, governor.step.divisor)
        run(1_000, 400)
        assertEquals(2, governor.step.divisor)
        run(60_000, 400)
        assertEquals(3, governor.step.divisor)
    }

    @Test
    fun qualityComesBackOnceTheEncoderIsCalmAgain() {
        run(1_600, 400)
        assertEquals(2, governor.step.divisor)
        run(20_000, 30)
        assertEquals(1.0, governor.step.bitrate, 0.0)
    }

    @Test
    fun aPhoneThatCannotHoldTheRateStopsBouncing() {
        run(1_000, 400)
        var changes = 0
        repeat(20) {
            val before = governor.step
            run(9_000, 30)
            run(1_000, 400)
            if (governor.step !== before) changes += 1
        }
        assertTrue("changed $changes times", changes <= 6)
    }

    @Test
    fun heatHoldsQualityDownUntilThePhoneCools() {
        assertTrue(governor.heated(CaptureHeat.relief(4)))
        assertEquals(2, governor.step.divisor)
        run(20_000, 20)
        assertEquals(2, governor.step.divisor)
        assertTrue(governor.heated(CaptureHeat.relief(1)))
        assertEquals(1.0, governor.step.bitrate, 0.0)
        assertFalse(governor.heated(0))
    }
}
