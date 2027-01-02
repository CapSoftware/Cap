package so.cap.kit

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class TranscriptionEstimateTest {
    @Test
    fun theFirstRunSeedsTheRateAndLaterRunsRefineIt() {
        assertEquals(0.8, TranscriptionEstimate.refine(null, 0.8), 1e-9)
        assertEquals(0.6, TranscriptionEstimate.refine(0.8, 0.4), 1e-9)
        assertEquals(0.5, TranscriptionEstimate.refine(0.6, 0.4), 1e-9)
    }

    @Test
    fun theRateIsWallTimeOverAudioTime() {
        assertEquals(
            0.789,
            TranscriptionEstimate.rate(wallSeconds = 39.0, audioSeconds = 49.43)!!,
            1e-3,
        )
        assertNull(TranscriptionEstimate.rate(wallSeconds = 3.0, audioSeconds = 0.0))
        assertNull(TranscriptionEstimate.rate(wallSeconds = 3.4, audioSeconds = 8.0))
    }

    @Test
    fun theTimeLeftIsUnknownUntilThisPhoneHasARate() {
        assertNull(TranscriptionEstimate.remaining(null, audioSeconds = 60.0, elapsedSeconds = 5.0))
        assertEquals(43.0, TranscriptionEstimate.remaining(0.8, 60.0, 5.0)!!, 1e-9)
        assertEquals(0.0, TranscriptionEstimate.remaining(0.8, 60.0, 90.0)!!, 1e-9)
    }
}
