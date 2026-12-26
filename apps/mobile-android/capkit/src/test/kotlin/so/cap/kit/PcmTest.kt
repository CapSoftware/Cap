package so.cap.kit

import kotlin.math.PI
import kotlin.math.abs
import kotlin.math.sin
import kotlin.math.sqrt
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class PcmTest {
    private fun tone(frequency: Double, rate: Int, seconds: Double): FloatArray =
        FloatArray((rate * seconds).toInt()) { sin(2 * PI * frequency * it / rate).toFloat() }

    private fun resample(input: FloatArray, from: Int, to: Int, chunk: Int): FloatArray {
        val resampler = Resampler(from, to)
        var output = FloatArray(0)
        var offset = 0
        while (offset < input.size) {
            val count = minOf(chunk, input.size - offset)
            output += resampler.process(input.copyOfRange(offset, offset + count))
            offset += count
        }
        return output + resampler.finish()
    }

    private fun rms(samples: FloatArray): Double =
        sqrt(samples.sumOf { it.toDouble() * it } / samples.size)

    @Test
    fun mixesChannelsToMono() {
        val mono = Pcm.mono(shortArrayOf(16_384, -16_384, 32_767, 32_767, 0), 4, 2)

        assertArrayEquals(floatArrayOf(0f, 32_767f / 32_768f), mono, 1e-6f)
    }

    @Test(expected = IllegalArgumentException::class)
    fun rejectsACountPastTheBuffer() {
        Pcm.mono(ShortArray(2), 3, 1)
    }

    @Test
    fun resamplesTo16kHzKeepingSpeechFrequencies() {
        val output = resample(tone(1_000.0, 48_000, 1.0), 48_000, 16_000, 1_237)

        assertEquals(16_000, output.size)
        for (index in 1_000 until 15_000) {
            val expected = sin(2 * PI * 1_000.0 * index / 16_000)
            assertTrue("sample $index", abs(output[index] - expected) < 0.01)
        }
    }

    @Test
    fun removesFrequenciesAboveTheNewNyquist() {
        val output = resample(tone(12_000.0, 48_000, 1.0), 48_000, 16_000, 4_096)

        assertTrue(rms(output.copyOfRange(1_000, 15_000)) < 0.01)
    }

    @Test
    fun chunkSizeDoesNotChangeTheOutput() {
        val input = tone(440.0, 44_100, 0.5)

        val whole = resample(input, 44_100, 16_000, input.size)
        val pieces = resample(input, 44_100, 16_000, 333)

        assertEquals(8_000, whole.size)
        assertArrayEquals(whole, pieces, 1e-6f)
    }
}
