package so.cap.mobile

import android.media.Image
import android.media.MediaCodec
import android.media.MediaCodecInfo
import android.media.MediaFormat
import android.media.MediaMuxer
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import java.io.File
import kotlinx.coroutines.runBlocking
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import so.cap.mobile.features.studio.findZooms

@RunWith(AndroidJUnit4::class)
class ZoomAnalyzerTest {
    @get:Rule(order = FreshAppState.OUTERMOST) val fresh = FreshAppState()

    private val video =
        File(InstrumentationRegistry.getInstrumentation().targetContext.cacheDir, "typing.mp4")

    @After
    fun removeVideo() {
        video.delete()
    }

    @Test
    fun typingIntoAFieldIsFoundAndZoomedOnFromTheEncodedVideo() {
        encode(video)

        val zooms = runBlocking { findZooms(video, FRAMES.toDouble() / FPS) {} }

        assertEquals(1, zooms.size)
        val zoom = zooms.single()
        assertTrue("${zoom.start}", zoom.start <= TYPING_START)
        assertTrue("${zoom.end}", zoom.end >= TYPING_START + CHARACTERS * TYPING_STEP)
        assertTrue("${zoom.x}", zoom.x * WIDTH in FIELD_LEFT.toDouble()..FIELD_RIGHT.toDouble())
        assertTrue("${zoom.y}", zoom.y * HEIGHT in FIELD_TOP.toDouble()..FIELD_BOTTOM.toDouble())
        assertTrue("${zoom.amount}", zoom.amount >= 1.25)
    }

    private fun lumaAt(frame: Int, x: Int, y: Int): Int {
        if (x !in FIELD_LEFT until FIELD_RIGHT || y !in FIELD_TOP until FIELD_BOTTOM) return 235
        val time = frame.toDouble() / FPS
        val typed =
            if (time < TYPING_START) 0 else ((time - TYPING_START) / TYPING_STEP + 1e-6).toInt() + 1
        val column = x - CHARACTER_LEFT
        val character = column / CHARACTER_PITCH
        val inCharacter =
            column >= 0 &&
                column % CHARACTER_PITCH < CHARACTER_WIDTH &&
                character < minOf(typed, CHARACTERS) &&
                y in CHARACTER_TOP until CHARACTER_TOP + CHARACTER_HEIGHT
        return if (inCharacter) 30 else 250
    }

    private fun fill(image: Image, frame: Int) {
        val luma = image.planes[0]
        for (y in 0 until HEIGHT) {
            for (x in 0 until WIDTH) {
                luma.buffer.put(
                    y * luma.rowStride + x * luma.pixelStride,
                    lumaAt(frame, x, y).toByte(),
                )
            }
        }
        for (plane in image.planes.drop(1)) {
            for (y in 0 until HEIGHT / 2) {
                for (x in 0 until WIDTH / 2) {
                    plane.buffer.put(y * plane.rowStride + x * plane.pixelStride, 128.toByte())
                }
            }
        }
    }

    private fun encode(file: File) {
        val format =
            MediaFormat.createVideoFormat(MediaFormat.MIMETYPE_VIDEO_AVC, WIDTH, HEIGHT).apply {
                setInteger(
                    MediaFormat.KEY_COLOR_FORMAT,
                    MediaCodecInfo.CodecCapabilities.COLOR_FormatYUV420Flexible,
                )
                setInteger(MediaFormat.KEY_BIT_RATE, 4_000_000)
                setInteger(MediaFormat.KEY_FRAME_RATE, FPS)
                setInteger(MediaFormat.KEY_I_FRAME_INTERVAL, 1)
            }
        val codec = MediaCodec.createEncoderByType(MediaFormat.MIMETYPE_VIDEO_AVC)
        val muxer = MediaMuxer(file.path, MediaMuxer.OutputFormat.MUXER_OUTPUT_MPEG_4)
        try {
            codec.configure(format, null, null, MediaCodec.CONFIGURE_FLAG_ENCODE)
            codec.start()
            val info = MediaCodec.BufferInfo()
            var track = -1
            var frame = 0
            var ended = false
            var finished = false
            while (!finished) {
                if (!ended) {
                    val input = codec.dequeueInputBuffer(WAIT_MICROS)
                    if (input >= 0) {
                        val timeUs = frame * 1_000_000L / FPS
                        if (frame == FRAMES) {
                            codec.queueInputBuffer(
                                input,
                                0,
                                0,
                                timeUs,
                                MediaCodec.BUFFER_FLAG_END_OF_STREAM,
                            )
                            ended = true
                        } else {
                            fill(checkNotNull(codec.getInputImage(input)), frame)
                            codec.queueInputBuffer(input, 0, WIDTH * HEIGHT * 3 / 2, timeUs, 0)
                            frame++
                        }
                    }
                }
                val output = codec.dequeueOutputBuffer(info, WAIT_MICROS)
                if (output == MediaCodec.INFO_OUTPUT_FORMAT_CHANGED) {
                    track = muxer.addTrack(codec.outputFormat)
                    muxer.start()
                }
                if (output < 0) continue
                val config = info.flags and MediaCodec.BUFFER_FLAG_CODEC_CONFIG != 0
                if (!config && info.size > 0) {
                    muxer.writeSampleData(track, checkNotNull(codec.getOutputBuffer(output)), info)
                }
                codec.releaseOutputBuffer(output, false)
                finished = info.flags and MediaCodec.BUFFER_FLAG_END_OF_STREAM != 0
            }
            muxer.stop()
        } finally {
            codec.release()
            muxer.release()
        }
    }

    private companion object {
        const val WIDTH = 352
        const val HEIGHT = 640
        const val FPS = 10
        const val FRAMES = 60
        const val FIELD_LEFT = 40
        const val FIELD_RIGHT = 312
        const val FIELD_TOP = 200
        const val FIELD_BOTTOM = 240
        const val CHARACTER_LEFT = 48
        const val CHARACTER_TOP = 208
        const val CHARACTER_WIDTH = 12
        const val CHARACTER_HEIGHT = 24
        const val CHARACTER_PITCH = 18
        const val CHARACTERS = 10
        const val TYPING_START = 1.0
        const val TYPING_STEP = 0.2
        const val WAIT_MICROS = 10_000L
    }
}
