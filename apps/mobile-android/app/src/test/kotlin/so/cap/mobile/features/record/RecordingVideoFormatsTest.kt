package so.cap.mobile.features.record

import org.junit.Assert.assertEquals
import org.junit.Test
import so.cap.kit.RecordingJob

class RecordingVideoFormatsTest {
    @Test
    fun theChosenCameraQualityAndFrameRateAreUsed() {
        val format =
            RecordingVideoFormats.camera(
                quality = 1440,
                framesPerSecond = 60,
                landscape = false,
                supported = { _, _, _ -> true },
            )

        assertEquals(RecordingJob.Format(1440, 2560, 60), format)
    }

    @Test
    fun anUnsupportedCameraFrameRateFallsBackToTheNextHonestRate() {
        val format =
            RecordingVideoFormats.camera(
                quality = 1080,
                framesPerSecond = 60,
                landscape = true,
                supported = { _, _, fps -> fps < 60 },
            )

        assertEquals(RecordingJob.Format(1920, 1080, 30), format)
    }

    @Test
    fun anUnsupportedCameraQualityFallsBackBeforeLoweringTheFrameRate() {
        val format =
            RecordingVideoFormats.camera(
                quality = 1440,
                framesPerSecond = 60,
                landscape = false,
                supported = { width, _, _ -> width <= 1080 },
            )

        assertEquals(RecordingJob.Format(1080, 1920, 60), format)
    }

    @Test
    fun aSmallerDisplayIsNotUpscaledForScreenRecording() {
        val format =
            RecordingVideoFormats.screen(
                displayWidth = 1080,
                displayHeight = 2400,
                quality = 1440,
                framesPerSecond = 60,
                supported = { _, _, _ -> true },
            )

        assertEquals(RecordingJob.Format(1080, 2400, 60), format)
    }

    @Test
    fun aLargeDisplayIsScaledToTheChosenScreenQuality() {
        val format =
            RecordingVideoFormats.screen(
                displayWidth = 1440,
                displayHeight = 3200,
                quality = 720,
                framesPerSecond = 30,
                supported = { _, _, _ -> true },
            )

        assertEquals(RecordingJob.Format(576, 1280, 30), format)
    }
}
