package so.cap.media

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class CaptureGovernorTest {
    private val governor = CaptureGovernor()
    private var now = 0L
    private var handingOver = 0L

    private fun run(millis: Long, fps: Int, busy: Double) {
        val until = now + millis * 1_000
        while (now < until) {
            now += 1_000_000L / fps
            handingOver += (1_000_000L / fps * busy).toLong()
            governor.encoded(now, handingOver)
        }
    }

    @Test
    fun anEncoderThatKeepsUpIsLeftAlone() {
        run(60_000, fps = 60, busy = 0.5)
        assertEquals(1.0, governor.step.bitrate, 0.0)
        assertEquals(1, governor.step.divisor)
    }

    @Test
    fun oneLongWaitChangesNothing() {
        run(2_000, fps = 60, busy = 0.1)
        now += 900_000
        handingOver += 900_000
        assertFalse(governor.encoded(now, handingOver))
        run(5_000, fps = 60, busy = 0.1)
        assertEquals(1.0, governor.step.bitrate, 0.0)
    }

    @Test
    fun aStillScreenIsNotAStrugglingEncoder() {
        run(60_000, fps = 2, busy = 0.02)
        assertEquals(1.0, governor.step.bitrate, 0.0)
    }

    @Test
    fun fallingBehindLowersTheBitrateAndNeverTheFrameRate() {
        run(1_600, fps = 25, busy = 0.95)
        assertEquals(0.75, governor.step.bitrate, 0.0)
        run(60_000, fps = 25, busy = 0.95)
        assertEquals(0.6, governor.step.bitrate, 0.0)
        assertEquals(1, governor.step.divisor)
    }

    @Test
    fun qualityComesBackOnceTheEncoderIsCalmAgain() {
        run(2_800, fps = 25, busy = 0.95)
        assertTrue(governor.step.bitrate < 1.0)
        run(20_000, fps = 30, busy = 0.1)
        assertEquals(1.0, governor.step.bitrate, 0.0)
    }

    @Test
    fun aPhoneThatCannotHoldTheRateStopsBouncing() {
        run(1_600, fps = 25, busy = 0.95)
        var changes = 0
        repeat(20) {
            val before = governor.step
            run(9_000, fps = 60, busy = 0.1)
            run(1_600, fps = 25, busy = 0.95)
            if (governor.step !== before) changes += 1
        }
        assertTrue("changed $changes times", changes <= 6)
    }

    @Test
    fun heatHoldsQualityDownUntilThePhoneCools() {
        assertTrue(governor.heated(CaptureHeat.relief(4)))
        assertEquals(2, governor.step.divisor)
        run(20_000, fps = 30, busy = 0.1)
        assertEquals(2, governor.step.divisor)
        assertTrue(governor.heated(CaptureHeat.relief(1)))
        assertEquals(1.0, governor.step.bitrate, 0.0)
        assertFalse(governor.heated(0))
    }

    @Test
    fun coolingDownLeavesTheBitrateLowForAnEncoderStillFallingBehind() {
        run(1_600, fps = 25, busy = 0.95)
        governor.heated(CaptureHeat.relief(4))
        assertTrue(governor.heated(0))
        assertEquals(0.75, governor.step.bitrate, 0.0)
        assertEquals(1, governor.step.divisor)
    }
}
