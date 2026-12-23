package so.cap.kit

import kotlin.math.PI
import kotlin.math.abs
import kotlin.math.ceil
import kotlin.math.cos
import kotlin.math.min
import kotlin.math.roundToLong
import kotlin.math.sin

object Pcm {
    const val SPEECH_RATE = 16_000

    fun mono(samples: ShortArray, count: Int, channels: Int): FloatArray {
        require(channels > 0) { "A PCM buffer needs at least one channel" }
        require(count in 0..samples.size) { "The PCM sample count is out of range" }
        val frames = count / channels
        val mono = FloatArray(frames)
        for (frame in 0 until frames) {
            var sum = 0f
            for (channel in 0 until channels) sum += samples[frame * channels + channel]
            mono[frame] = sum / channels / 32_768f
        }
        return mono
    }
}

/**
 * Two sample rates only ever meet at a few places between two input samples (one for 48 kHz to 16
 * kHz, 160 for 44.1 kHz), so the filter is worked out once for each of them.
 */
class Resampler(private val inputRate: Int, private val outputRate: Int) {
    private val phases: Int
    private val step: Int
    private val half: Int
    private val weights: FloatArray
    private var pending = FloatArray(BLOCK)
    private var size: Int
    private var position: Int
    private var phase = 0
    private var consumed = 0L
    private var produced = 0L

    init {
        require(inputRate > 0 && outputRate > 0) { "Sample rates must be positive" }
        val shared = gcd(inputRate, outputRate)
        phases = outputRate / shared
        step = inputRate / shared
        val cutoff = 0.5 * min(1.0, outputRate.toDouble() / inputRate) * PASSBAND
        val reach = ZERO_CROSSINGS / (2 * cutoff)
        half = ceil(reach).toInt()
        size = half
        position = half
        weights =
            FloatArray(phases * half * 2) { index ->
                val offset = index % (half * 2) - (half - 1)
                val x = abs(offset - (index / (half * 2)).toDouble() / phases)
                if (x > reach) return@FloatArray 0f
                val argument = 2 * cutoff * x
                val sinc = if (argument == 0.0) 1.0 else sin(PI * argument) / (PI * argument)
                val window = 0.42 + 0.5 * cos(PI * x / reach) + 0.08 * cos(2 * PI * x / reach)
                (2 * cutoff * sinc * window).toFloat()
            }
    }

    fun process(input: FloatArray, count: Int = input.size): FloatArray {
        require(count in 0..input.size) { "The sample count is out of range" }
        append(input, count)
        consumed += count
        return drain(limit = Long.MAX_VALUE)
    }

    fun finish(): FloatArray {
        append(FloatArray(half * 2), half * 2)
        val expected = (consumed * outputRate.toDouble() / inputRate).roundToLong()
        return drain(limit = expected)
    }

    private fun append(input: FloatArray, count: Int) {
        if (size + count > pending.size) {
            pending = pending.copyOf(maxOf(pending.size * 2, size + count))
        }
        input.copyInto(pending, size, 0, count)
        size += count
    }

    private fun drain(limit: Long): FloatArray {
        val ready = (size - position).coerceAtLeast(0).toLong() * phases / step + 1
        val output = FloatArray(minOf(ready, limit - produced).coerceAtLeast(0).toInt())
        var written = 0
        while (written < output.size && position + half < size) {
            output[written++] = sample()
            phase += step
            position += phase / phases
            phase %= phases
        }
        produced += written
        val keep = (position - half).coerceIn(0, size)
        if (keep > 0) {
            pending.copyInto(pending, 0, keep, size)
            size -= keep
            position -= keep
        }
        return output.copyOf(written)
    }

    private fun sample(): Float {
        val samples = pending
        val filter = weights
        val width = half * 2
        val row = phase * width
        val first = position - half + 1
        var sum = 0f
        for (index in 0 until width) sum += samples[first + index] * filter[row + index]
        return sum
    }

    private companion object {
        const val PASSBAND = 0.92
        const val ZERO_CROSSINGS = 16.0
        const val BLOCK = 8_192

        tailrec fun gcd(a: Int, b: Int): Int = if (b == 0) a else gcd(b, a % b)
    }
}
