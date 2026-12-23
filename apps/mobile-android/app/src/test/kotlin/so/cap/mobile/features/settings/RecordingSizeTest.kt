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
            RecordingSize(phone, 1080, 30).instantBytesPerMinute,
        )
    }

    @Test
    fun studioCountsItsCameraFileToo() {
        val size = RecordingSize(phone, 1080, 60)
        assertEquals(
            VideoFormat.studioCameraBitrate(1080, 1920, 60) * 60L / 8,
            size.studioBytesPerMinute(withCamera = true) -
                size.studioBytesPerMinute(withCamera = false),
        )
        assertTrue(size.studioBytesPerMinute(withCamera = false) > size.instantBytesPerMinute)
    }

    @Test
    fun aHigherQualityNeverLooksSmaller() {
        val sizes =
            RecordingDefaults.QUALITIES.map {
                RecordingSize(phone, it, framesPerSecond = 30).instantBytesPerMinute
            }
        assertEquals(sizes.sorted(), sizes)
        assertTrue(sizes.first() < sizes.last())
    }
}
