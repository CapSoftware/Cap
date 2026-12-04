package so.cap.mobile.services

import org.junit.Assert.assertEquals
import org.junit.Test
import so.cap.kit.RecordingJob

class ScreenRecordingFormatTest {
    @Test
    fun theSavedScreenQualityAndFrameRateChooseTheRecordingFormat() {
        val format =
            screenRecordingFormat(
                displayWidth = 1440,
                displayHeight = 3200,
                quality = 720,
                framesPerSecond = 30,
                supported = { _, _, _ -> true },
            )

        assertEquals(RecordingJob.Format(576, 1280, 30), format)
    }

    @Test
    fun anUnsupportedScreenFrameRateFallsBackHonestly() {
        val format =
            screenRecordingFormat(
                displayWidth = 1080,
                displayHeight = 2400,
                quality = 1080,
                framesPerSecond = 60,
                supported = { _, _, fps -> fps < 60 },
            )

        assertEquals(RecordingJob.Format(864, 1920, 30), format)
    }
}
