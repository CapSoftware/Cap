package so.cap.media

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class FrameClockTest {
    private val second = 1_000_000_000L
    private val frame = second / 30
    private val now = 5_000 * second

    @Test
    fun aRealtimeCameraKeepsItsOwnStampsWhileTheyAreNearTheCaptureClock() {
        val clock = FrameClock(realtime = true)
        assertEquals(now - 80_000_000, clock.stamp(now - 80_000_000, now))
        assertEquals(now + frame + 27_000_000, clock.stamp(now + frame + 27_000_000, now + frame))
    }

    @Test
    fun stampsAheadOfTheCaptureClockAreLeftAlone() {
        val clock = FrameClock(realtime = true)
        assertEquals(now + 3_600 * second, clock.stamp(now + 3_600 * second, now))
        assertEquals(now + 7_200 * second, clock.stamp(now + 7_200 * second, now + frame))
    }

    @Test
    fun aCameraOnItsOwnClockIsTiedToTheArrivalOfItsFirstFrame() {
        val clock = FrameClock(realtime = false)
        assertEquals(now, clock.stamp(7 * second, now))
        assertEquals(now + frame, clock.stamp(7 * second + frame, now + frame + 4_000_000))
        assertEquals(now + 2 * frame, clock.stamp(7 * second + 2 * frame, now + 2 * frame))
    }

    @Test
    fun aCameraOnItsOwnClockIsTiedToArrivalHoweverCloseOrFarAheadItsStampsAre() {
        assertEquals(now, FrameClock(realtime = false).stamp(now - 300_000_000, now))
        assertEquals(now, FrameClock(realtime = false).stamp(now + 3_600 * second, now))
    }

    @Test
    fun aRealtimeCameraWhoseStampsTrailTheCaptureClockIsTiedToArrival() {
        val clock = FrameClock(realtime = true)
        val asleep = 3_600 * second
        assertEquals(now, clock.stamp(now - asleep, now))
        assertEquals(now + frame, clock.stamp(now - asleep + frame, now + frame + 4_000_000))
    }

    @Test
    fun aStampExactlyASecondBehindIsStillTrusted() {
        assertEquals(now - second, FrameClock(realtime = true).stamp(now - second, now))
        assertEquals(now, FrameClock(realtime = true).stamp(now - second - 1, now))
    }

    @Test
    fun aClockThatRunsSlowNeverFallsMoreThanASecondBehind() {
        val clock = FrameClock(realtime = true)
        var last = Long.MIN_VALUE
        for (index in 0 until 300L) {
            val arrival = now + index * frame
            val stamp = clock.stamp(now + index * frame / 1_000, arrival)
            assertTrue("frame $index is stamped $stamp at $arrival", arrival - stamp in 0..second)
            assertTrue("frame $index goes back in time", stamp > last)
            last = stamp
        }
    }

    @Test
    fun aScreenKeepsItsOwnStampsHoweverLateTheFirstPictureArrives() {
        val slept = 3_600 * second
        val clock = FrameClock.screen(slept)
        assertEquals(now, clock.stamp(now - slept, now + 240_000_000))
        assertEquals(now + frame, clock.stamp(now - slept + frame, now + 250_000_000))
    }

    @Test
    fun aScreenStampThatCannotBeTrueIsTiedToArrival() {
        assertEquals(now, FrameClock.screen(0).stamp(now + second, now))
        assertEquals(now, FrameClock.screen(0).stamp(now - 2 * second, now))
    }
}
