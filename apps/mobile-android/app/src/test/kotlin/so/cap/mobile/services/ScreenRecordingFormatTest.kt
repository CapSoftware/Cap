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
                capFrameRate = { _, _, fps -> fps },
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
                capFrameRate = { _, _, fps -> fps.takeIf { it < 60 } },
            )

        assertEquals(RecordingJob.Format(864, 1920, 30), format)
    }

    @Test
    fun aLimitedScreenEncoderCapsTheFrameRateHonestly() {
        val format =
            screenRecordingFormat(
                displayWidth = 1080,
                displayHeight = 2400,
                quality = 1080,
                framesPerSecond = 60,
                capFrameRate = { _, _, fps -> if (fps == 60) 45 else fps },
            )

        assertEquals(RecordingJob.Format(864, 1920, 45), format)
    }
}
