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
                supported = { _, _, _ -> true },
            )

        assertEquals(RecordingJob.Format(720, 1280, 30), format)
    }

    @Test
    fun anUnsupportedStudioCameraFormatFallsBackHonestly() {
        val format =
            studioCameraFormat(
                quality = 1440,
                framesPerSecond = 60,
                supported = { width, _, fps -> width <= 1080 && fps <= 30 },
            )

        assertEquals(RecordingJob.Format(1080, 1920, 30), format)
    }
}
