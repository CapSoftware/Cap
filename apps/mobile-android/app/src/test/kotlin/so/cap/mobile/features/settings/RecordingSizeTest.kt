package so.cap.mobile.features.settings

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import so.cap.media.ScreenSize
import so.cap.media.VideoFormat
import so.cap.mobile.app.RecordingDefaults

class RecordingSizeTest {
    private val phone = ScreenSize(1080, 2400)

    @Test
    fun theEstimateIsWhatTheEncoderIsAskedForPlusSound() {
        assertEquals(
            (VideoFormat.screenBitrate(864, 1920) + 96_000L) * 60 / 8,
            screenBytesPerMinute(phone, 1080, 30),
        )
    }

    @Test
    fun aHigherQualityNeverLooksSmaller() {
        val sizes =
            RecordingDefaults.QUALITIES.map {
                screenBytesPerMinute(phone, it, framesPerSecond = 30)
            }
        assertEquals(sizes.sorted(), sizes)
        assertTrue(sizes.first() < sizes.last())
    }
}
