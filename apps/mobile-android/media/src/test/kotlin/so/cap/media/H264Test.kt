package so.cap.media

import android.media.MediaCodecInfo.CodecProfileLevel
import java.nio.ByteBuffer
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Test

class H264Test {
    private fun stream(vararg bytes: Int) =
        ByteBuffer.wrap(ByteArray(bytes.size) { bytes[it].toByte() })

    @Test
    fun unitsAreSplitOnThreeAndFourByteStartCodes() {
        val units =
            H264.units(stream(0, 0, 0, 1, 0x67, 0x64, 0, 0, 1, 0x68, 0xEE, 0, 0, 0, 1, 0x65, 0x88))
        assertEquals(3, units.size)
        assertArrayEquals(byteArrayOf(0x67, 0x64), units[0])
        assertArrayEquals(byteArrayOf(0x68, 0xEE.toByte()), units[1])
        assertArrayEquals(byteArrayOf(0x65, 0x88.toByte()), units[2])
        assertEquals(listOf(7, 8, 5), units.map(H264::type))
    }

    @Test
    fun readingUnitsLeavesTheBufferWhereItWas() {
        val buffer = stream(9, 9, 0, 0, 1, 0x41, 0x9A)
        buffer.position(2)
        assertArrayEquals(byteArrayOf(0x41, 0x9A.toByte()), H264.units(buffer).single())
        assertEquals(2, buffer.position())
    }

    @Test
    fun samplesBecomeLengthPrefixedWithoutParameterSets() {
        val sample =
            H264.lengthPrefixed(
                stream(
                    0,
                    0,
                    0,
                    1,
                    0x67,
                    1,
                    0,
                    0,
                    0,
                    1,
                    0x68,
                    2,
                    0,
                    0,
                    0,
                    1,
                    0x06,
                    5,
                    0,
                    0,
                    1,
                    0x65,
                    7,
                    8,
                )
            )
        assertArrayEquals(byteArrayOf(0, 0, 0, 2, 0x06, 5, 0, 0, 0, 3, 0x65, 7, 8), sample)
    }

    @Test
    fun aBufferOfParameterSetsAloneIsEmpty() {
        assertEquals(0, H264.lengthPrefixed(stream(0, 0, 0, 1, 0x67, 1, 0, 0, 0, 1, 0x68, 2)).size)
    }

    @Test
    fun levelFitsTheFrameSizeAndRate() {
        assertEquals(CodecProfileLevel.AVCLevel3, H264.level(320, 568, 30))
        assertEquals(CodecProfileLevel.AVCLevel31, H264.level(720, 1280, 30))
        assertEquals(CodecProfileLevel.AVCLevel4, H264.level(1080, 1920, 30))
        assertEquals(CodecProfileLevel.AVCLevel4, H264.level(1920, 1080, 30))
        assertEquals(CodecProfileLevel.AVCLevel42, H264.level(1920, 1080, 60))
        assertEquals(CodecProfileLevel.AVCLevel5, H264.level(2560, 1440, 30))
        assertEquals(CodecProfileLevel.AVCLevel51, H264.level(3840, 2160, 30))
    }

    @Test
    fun bitratesMatchTheIosApp() {
        assertEquals(4_000_000, VideoFormat.CAMERA_BITRATE)
        assertEquals(2_500_000, VideoFormat.screenBitrate(320, 568))
        assertEquals(3_391_024, VideoFormat.screenBitrate(884, 1918))
        assertEquals(4_147_200, VideoFormat.screenBitrate(1080, 1920))
        assertEquals(8_000_000, VideoFormat.screenBitrate(2160, 3840))
    }
}
