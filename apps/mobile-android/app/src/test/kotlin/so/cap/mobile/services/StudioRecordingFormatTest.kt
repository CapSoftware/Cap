package so.cap.mobile.services

import org.junit.Assert.assertEquals
import org.junit.Test
import so.cap.kit.RecordingJob

class StudioRecordingFormatTest {
    @Test
    fun theSavedStudioQualityAndFrameRateChooseTheCameraFormat() {
        val format =
            studioCameraFormat(
                quality = 720,
                framesPerSecond = 30,
                capFrameRate = { _, _, fps -> fps },
            )

        assertEquals(RecordingJob.Format(720, 1280, 30), format)
    }

    @Test
    fun anUnsupportedStudioCameraFormatFallsBackHonestly() {
        val format =
            studioCameraFormat(
                quality = 1440,
                framesPerSecond = 60,
                capFrameRate = { width, _, fps -> fps.takeIf { width <= 1080 && fps <= 30 } },
            )

        assertEquals(RecordingJob.Format(1080, 1920, 30), format)
    }

    @Test
    fun aLimitedStudioEncoderCapsTheCameraFrameRateHonestly() {
        val format =
            studioCameraFormat(
                quality = 1080,
                framesPerSecond = 60,
                capFrameRate = { _, _, fps -> if (fps == 60) 45 else fps },
            )

        assertEquals(RecordingJob.Format(1080, 1920, 45), format)
    }
}
