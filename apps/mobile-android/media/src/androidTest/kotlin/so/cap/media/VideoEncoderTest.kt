package so.cap.media

import android.media.MediaCodecInfo.CodecProfileLevel
import android.media.MediaCodecList
import android.media.MediaFormat
import android.os.Handler
import android.os.HandlerThread
import androidx.test.platform.app.InstrumentationRegistry
import java.io.File
import java.nio.ByteBuffer
import java.util.concurrent.CompletableFuture
import java.util.concurrent.TimeUnit
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class VideoEncoderTest {
    private class Sample(val data: ByteArray, val timeUs: Long, val sync: Boolean) {
        val types: List<Int>
            get() {
                val buffer = ByteBuffer.wrap(data)
                val types = ArrayList<Int>()
                while (buffer.hasRemaining()) {
                    val length = buffer.int
                    types += buffer.get(buffer.position()).toInt() and 0x1F
                    buffer.position(buffer.position() + length)
                }
                return types
            }
    }

    private class Encoded(
        val codecName: String,
        val parameters: List<Pair<ByteArray, ByteArray>>,
        val samples: List<Sample>,
    )

    private val thread = HandlerThread("video-encoder-test").apply { start() }
    private val format = VideoFormat(720, 1280, 30, VideoFormat.CAMERA_BITRATE)

    @After
    fun tearDown() {
        thread.quitSafely()
    }

    private fun encode(
        frames: Int,
        afterFrame: (Int, VideoEncoder) -> Unit = { _, _ -> },
    ): Encoded {
        val parameters = ArrayList<Pair<ByteArray, ByteArray>>()
        val samples = ArrayList<Sample>()
        val ended = CompletableFuture<Unit>()
        val encoder =
            VideoEncoder(
                format,
                2f,
                Handler(thread.looper),
                onParameters = { sps, pps -> parameters += sps to pps },
                onSample = { data, timeUs, sync ->
                    val sample = SampleBuffer().apply { put(data) }
                    val size = H264.lengthPrefix(sample, 0)
                    samples += Sample(sample.bytes.copyOf(size), timeUs, sync)
                },
                onEnd = { ended.complete(Unit) },
                onError = ended::completeExceptionally,
            )
        val surface = PatternSurface(encoder.inputSurface, format.width, format.height)
        for (frame in 0 until frames) {
            surface.draw(frame, frame * 1_000_000_000L / format.fps)
            afterFrame(frame, encoder)
        }
        encoder.finish()
        ended.get(60, TimeUnit.SECONDS)
        surface.release()
        encoder.release()
        return Encoded(encoder.codecName, parameters, samples)
    }

    private fun note(name: String, text: String) {
        val directory = InstrumentationRegistry.getArguments().getString("additionalTestOutputDir")
        if (directory != null) File(directory, name).writeText(text)
    }

    @Test
    fun surfaceFramesComeOutAsLengthPrefixedH264() {
        val encoded = encode(90)
        val (sps, pps) = encoded.parameters.single()
        assertEquals(H264.SPS, H264.type(sps))
        assertEquals(H264.PPS, H264.type(pps))
        assertEquals(90, encoded.samples.size)
        assertEquals((0 until 90).map { it * 1_000_000L / 30 }, encoded.samples.map { it.timeUs })
        assertTrue(encoded.samples.first().sync)
        for (sample in encoded.samples) {
            val types = sample.types
            assertFalse(types.contains(H264.SPS) || types.contains(H264.PPS))
            assertEquals(sample.sync, types.contains(5))
            assertEquals(!sample.sync, types.contains(1))
        }
        note(
            "video-encoder.txt",
            "codec=${encoded.codecName} profile_idc=${sps[1].toInt() and 0xFF} level_idc=${sps[3].toInt() and 0xFF} " +
                "keyFramesAtUs=${encoded.samples.filter { it.sync }.map { it.timeUs }}\n",
        )
    }

    @Test
    fun theBestOfferedProfileIsUsed() {
        val encoded = encode(5)
        val offered =
            MediaCodecList(MediaCodecList.REGULAR_CODECS)
                .codecInfos
                .single { it.name == encoded.codecName }
                .getCapabilitiesForType(MediaFormat.MIMETYPE_VIDEO_AVC)
                .profileLevels
                .filter { it.level >= H264.level(format.width, format.height, format.fps) }
                .map { it.profile }
        val profile = encoded.parameters.single().first[1].toInt() and 0xFF
        note(
            "video-profiles.txt",
            "codec=${encoded.codecName} offered=$offered profile_idc=$profile\n",
        )
        when {
            CodecProfileLevel.AVCProfileHigh in offered -> assertEquals(100, profile)
            CodecProfileLevel.AVCProfileMain in offered -> assertEquals(77, profile)
        }
    }

    @Test
    fun aRequestedSyncFrameArrivesBeforeTheNextInterval() {
        val encoded = encode(50) { frame, encoder -> if (frame == 20) encoder.requestSyncFrame() }
        val keys = encoded.samples.withIndex().filter { it.value.sync }.map { it.index }
        note("video-sync-request.txt", "codec=${encoded.codecName} keyFrameIndices=$keys\n")
        assertEquals(0, keys.first())
        assertEquals(2, keys.size)
        assertTrue(keys[1] in 1 until 50)
    }
}
