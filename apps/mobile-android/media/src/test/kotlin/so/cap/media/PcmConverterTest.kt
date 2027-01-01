package so.cap.media

import java.io.ByteArrayOutputStream
import kotlin.math.PI
import kotlin.math.abs
import kotlin.math.log10
import kotlin.math.roundToInt
import kotlin.math.sin
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class PcmConverterTest {
    private fun bytes(samples: List<Int>): ByteArray {
        val out = ByteArray(samples.size * 2)
        samples.forEachIndexed { index, value ->
            out[index * 2] = value.toByte()
            out[index * 2 + 1] = (value shr 8).toByte()
        }
        return out
    }

    private fun samples(pcm: ByteArray): List<Int> =
        List(pcm.size / 2) { (pcm[it * 2].toInt() and 0xFF) or (pcm[it * 2 + 1].toInt() shl 8) }

    private fun tone(hertz: Int, sampleRate: Int, frames: Int, amplitude: Int = 12_000): List<Int> =
        List(frames) { (amplitude * sin(2 * PI * hertz * it / sampleRate)).roundToInt() }

    private fun signalToErrorDecibels(expected: List<Int>, actual: List<Int>): Double {
        val signal = expected.sumOf { it.toDouble() * it }
        val error =
            expected.zip(actual).sumOf { (wanted, got) ->
                (wanted - got).toDouble().let { it * it }
            }
        return 10 * log10(signal / error)
    }

    private fun risingCrossings(samples: List<Int>): Int =
        samples.zipWithNext().count { (before, after) -> before < 0 && after >= 0 }

    @Test
    fun fortyEightKilohertzMonoPassesThroughUntouched() {
        val pcm = bytes(tone(1_000, 48_000, 960))
        val converted = PcmConverter(48_000, 1).convert(pcm + ByteArray(64), 960)
        assertArrayEquals(pcm, converted)
    }

    @Test
    fun stereoIsAveragedToMono() {
        val stereo = bytes(listOf(1_000, 3_000, -2_000, -4_000, 32_767, 32_767, -32_768, -32_768))
        assertEquals(
            listOf(2_000, -3_000, 32_767, -32_768),
            samples(PcmConverter(48_000, 2).convert(stereo, 4)),
        )
    }

    @Test
    fun aSecondAt44100HertzBecomesASecondAt48000WithTheSamePitchAndLevel() {
        val converted =
            samples(PcmConverter(44_100, 1).convert(bytes(tone(1_000, 44_100, 44_100)), 44_100))
        assertEquals(47_999, converted.size)
        assertEquals(1_000, risingCrossings(converted) + 1)
        assertTrue(signalToErrorDecibels(tone(1_000, 48_000, converted.size), converted) > 45)
        assertEquals(12_000.0, converted.maxOf { abs(it) }.toDouble(), 120.0)
    }

    @Test
    fun aHigherVoiceBandToneKeepsItsPitch() {
        val converted =
            samples(PcmConverter(44_100, 1).convert(bytes(tone(3_000, 44_100, 44_100)), 44_100))
        assertEquals(3_000, risingCrossings(converted) + 1)
        assertTrue(signalToErrorDecibels(tone(3_000, 48_000, converted.size), converted) > 26)
    }

    @Test
    fun stereoAt44100HertzIsAveragedAndThenResampled() {
        val left = tone(1_000, 44_100, 4_410, amplitude = 8_000)
        val right = tone(1_000, 44_100, 4_410, amplitude = 16_000)
        val stereo = bytes(left.zip(right).flatMap { (one, other) -> listOf(one, other) })
        val converted = samples(PcmConverter(44_100, 2).convert(stereo, 4_410))
        assertEquals(4_799, converted.size)
        assertTrue(signalToErrorDecibels(tone(1_000, 48_000, converted.size), converted) > 45)
    }

    @Test
    fun buffersOfAnySizeGiveTheSameSamplesAsOneBuffer() {
        val source = tone(700, 44_100, 22_050)
        val whole = PcmConverter(44_100, 1).convert(bytes(source), source.size)
        val converter = PcmConverter(44_100, 1)
        val pieces = ByteArrayOutputStream()
        var start = 0
        for (size in generateSequence(1) { it * 3 % 1_021 + 1 }) {
            if (start >= source.size) break
            val piece = source.subList(start, minOf(source.size, start + size))
            pieces.write(converter.convert(bytes(piece), piece.size))
            start += piece.size
        }
        assertArrayEquals(whole, pieces.toByteArray())
    }

    @Test
    fun anHourInShortBuffersNeitherGainsNorLosesTime() {
        val converter = PcmConverter(44_100, 1)
        val buffer = ByteArray(882 * 2)
        var frames = 0L
        repeat(3_600 * 50) { frames += converter.convert(buffer, 882).size / 2 }
        assertEquals(3_600L * 48_000 - 1, frames)
    }

    @Test
    fun aBufferIsTimedFromTheRecordersOwnAnchor() {
        assertEquals(5_500_000_000, audioTimeNs(48_000, 24_000, 5_000_000_000, 48_000))
        assertEquals(4_500_000_000, audioTimeNs(0, 22_050, 5_000_000_000, 44_100))
        assertEquals(5_000_000_000, audioTimeNs(7, 7, 5_000_000_000, 44_100))
    }
}
