package so.cap.mobile.features.record

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class FirstRecordingTest {
    @Test
    fun saysTenSecondsWillDoThenThatItHasEnough() {
        assertEquals(FirstRecording.Ready, firstRecording(true, RecorderVisualPhase.Idle, 0))
        assertEquals(FirstRecording.Rolling, firstRecording(true, RecorderVisualPhase.Live, 9))
        assertEquals(FirstRecording.Enough, firstRecording(true, RecorderVisualPhase.Live, 10))
    }

    @Test
    fun leavesTheCountdownAPauseAndSavingToTheRecorder() {
        listOf(
                RecorderVisualPhase.Countdown,
                RecorderVisualPhase.Paused,
                RecorderVisualPhase.Saving,
                RecorderVisualPhase.After,
            )
            .forEach { assertNull(firstRecording(true, it, 4)) }
    }

    @Test
    fun saysNothingOnceSomeoneHasRecorded() {
        RecorderVisualPhase.entries.forEach { assertNull(firstRecording(false, it, 4)) }
    }
}
