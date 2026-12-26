package so.cap.media

import android.os.Handler
import android.os.HandlerThread
import androidx.test.platform.app.InstrumentationRegistry
import java.io.File
import java.util.concurrent.CompletableFuture
import java.util.concurrent.TimeUnit
import kotlin.math.PI
import kotlin.math.sin
import org.junit.After
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class AudioEncoderTest {
    private class Encoded(
        val codecName: String,
        val configuration: ByteArray,
        val packets: List<Pair<Long, ByteArray>>,
    )

    private val thread = HandlerThread("audio-encoder-test").apply { start() }
    private val handler = Handler(thread.looper)

    @After
    fun tearDown() {
        thread.quitSafely()
    }

    private fun tone(frames: Int, silentFrames: Int): ByteArray {
        val pcm = ByteArray(frames * AudioEncoder.BYTES_PER_FRAME)
        for (frame in silentFrames until frames) {
            val value =
                (12_000 * sin(2 * PI * 1_000 * (frame - silentFrames) / AudioEncoder.SAMPLE_RATE))
                    .toInt()
            pcm[frame * 2] = value.toByte()
            pcm[frame * 2 + 1] = (value shr 8).toByte()
        }
        return pcm
    }

    private fun encode(pcm: ByteArray, cutoff: Long): Encoded {
        val configurations = ArrayList<ByteArray>()
        val packets = ArrayList<Pair<Long, ByteArray>>()
        val ended = CompletableFuture<AudioEncoder>()
        handler.post {
            lateinit var encoder: AudioEncoder
            encoder =
                AudioEncoder(
                    handler,
                    onConfiguration = { configurations += it },
                    onPacket = { data, time ->
                        packets += time to ByteArray(data.remaining()).also(data::get)
                    },
                    onEnd = { ended.complete(encoder) },
                    onError = ended::completeExceptionally,
                )
            for (start in pcm.indices step 1_920) {
                encoder.encode(pcm.copyOfRange(start, minOf(pcm.size, start + 1_920)))
            }
            encoder.encode(ByteArray(AudioEncoder.DELAY_FRAMES * AudioEncoder.BYTES_PER_FRAME))
            encoder.finish(cutoff)
        }
        val encoder = ended.get(60, TimeUnit.SECONDS)
        encoder.release()
        return Encoded(encoder.codecName, configurations.single(), packets)
    }

    @Test
    fun packetsAreTimedByCountFromZeroAndCoverTheInput() {
        val encoded = encode(tone(96_000, 24_000), 96_000)
        assertArrayEquals(byteArrayOf(0x11, 0x88.toByte()), encoded.configuration)
        assertEquals((0 until 94).map { it * 1_024L }, encoded.packets.map { it.first })
        assertTrue(encoded.packets.all { it.second.isNotEmpty() })
        val directory = InstrumentationRegistry.getArguments().getString("additionalTestOutputDir")
        if (directory != null) {
            val output = File(directory, "audio-onset").apply { mkdirs() }
            val writer =
                Fmp4Writer(
                    Fmp4Track.Audio(
                        AudioEncoder.SAMPLE_RATE,
                        1,
                        AudioEncoder.BITRATE,
                        encoded.configuration,
                    ),
                    96_000,
                ) { fragment ->
                    File(output, "audio_%06d.m4s".format(fragment.index))
                        .writeBytes(fragment.toByteArray())
                }
            File(output, "audio_init.mp4").writeBytes(writer.initialization())
            encoded.packets.forEach { (time, data) -> writer.append(data, time, true) }
            writer.finish(94 * 1_024L)
            File(output, "codec.txt").writeText("codec=${encoded.codecName}\n")
        }
    }

    @Test
    fun packetsThatStartAtOrAfterTheCutoffAreLeftOut() {
        val encoded = encode(tone(48_000, 0), 10_240)
        assertEquals((0 until 10).map { it * 1_024L }, encoded.packets.map { it.first })
    }

    @Test
    fun aCutoffInsideAPacketKeepsThatPacket() {
        val encoded = encode(tone(48_000, 0), 48_000)
        assertEquals(47, encoded.packets.size)
        assertEquals(46 * 1_024L, encoded.packets.last().first)
    }
}
