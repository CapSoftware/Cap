package so.cap.media

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class VideoEncoderCapabilitiesTest {
    @Test
    fun aHardwareEncoderThatAchievesTheRequestedRateKeepsIt() {
        assertEquals(
            60,
            VideoEncoderCapabilities.decideFrameRate(
                framesPerSecond = 60,
                encoderName = "c2.qti.avc.encoder",
                achievableUpper = 60.0,
                supportsRate = { false },
            ),
        )
    }

    @Test
    fun aHardwareEncoderIsCappedAtItsAchievableRate() {
        assertEquals(
            45,
            VideoEncoderCapabilities.decideFrameRate(
                framesPerSecond = 60,
                encoderName = "c2.qti.avc.encoder",
                achievableUpper = 45.9,
                supportsRate = { true },
            ),
        )
    }

    @Test
    fun missingAchievableRatesFallBackToSizeAndRateSupport() {
        assertEquals(
            60,
            VideoEncoderCapabilities.decideFrameRate(
                framesPerSecond = 60,
                encoderName = "c2.qti.avc.encoder",
                achievableUpper = null,
                supportsRate = { it == 60 },
            ),
        )
        assertNull(
            VideoEncoderCapabilities.decideFrameRate(
                framesPerSecond = 60,
                encoderName = "c2.qti.avc.encoder",
                achievableUpper = null,
                supportsRate = { it < 60 },
            )
        )
    }

    @Test
    fun androidSoftwareEncodersAreLimitedToThirtyFramesASecond() {
        assertEquals(
            30,
            VideoEncoderCapabilities.decideFrameRate(
                framesPerSecond = 60,
                encoderName = "c2.android.avc.encoder",
                achievableUpper = 60.0,
                supportsRate = { true },
            ),
        )
        assertEquals(
            30,
            VideoEncoderCapabilities.decideFrameRate(
                framesPerSecond = 60,
                encoderName = "OMX.google.h264.encoder",
                achievableUpper = 60.0,
                supportsRate = { true },
            ),
        )
    }

    @Test
    fun aSoftwareEncoderStillHonoursALowerAchievableRate() {
        assertEquals(
            24,
            VideoEncoderCapabilities.decideFrameRate(
                framesPerSecond = 60,
                encoderName = "c2.android.avc.encoder",
                achievableUpper = 24.0,
                supportsRate = { true },
            ),
        )
    }

    @Test
    fun anUnsupportedSoftwareCapIsNotUsed() {
        assertNull(
            VideoEncoderCapabilities.decideFrameRate(
                framesPerSecond = 60,
                encoderName = "c2.android.avc.encoder",
                achievableUpper = null,
                supportsRate = { it < 30 },
            )
        )
    }
}
