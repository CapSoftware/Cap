package so.cap.mobile.services

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class StudioRecordingStateTest {
    @Test
    fun aPausedRecordingKeepsTheTimeItWasPausedAt() {
        val paused = StudioRecordingState.Recording(startedAt = 1_000, pausedAt = 4_000)

        assertTrue(paused.paused)
        assertEquals(3_000, paused.elapsed(nowMillis = 60_000))
        assertEquals(3_000, paused.elapsed(nowMillis = 120_000))
    }

    @Test
    fun aRunningRecordingCountsUpToNow() {
        val running = StudioRecordingState.Recording(startedAt = 1_000)

        assertFalse(running.paused)
        assertEquals(59_000, running.elapsed(nowMillis = 60_000))
    }
}
