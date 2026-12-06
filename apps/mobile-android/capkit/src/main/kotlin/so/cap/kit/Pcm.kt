package so.cap.kit

import kotlin.math.PI
import kotlin.math.abs
import kotlin.math.ceil
import kotlin.math.cos
import kotlin.math.floor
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

class Resampler(private val inputRate: Int, private val outputRate: Int) {
    private val step = inputRate.toDouble() / outputRate
    private val cutoff = 0.5 * min(1.0, outputRate.toDouble() / inputRate) * PASSBAND
    private val reach = ZERO_CROSSINGS / (2 * cutoff)
    private val margin = ceil(reach).toInt() + 1
    private val table = FloatArray((reach * PHASES).toInt() + 2)
    private var pending = FloatArray(BLOCK)
    private var size = margin
    private var position = margin.toDouble()
    private var consumed = 0L
    private var produced = 0L

    init {
        require(inputRate > 0 && outputRate > 0) { "Sample rates must be positive" }
        for (index in table.indices) {
            val x = index.toDouble() / PHASES
            if (x > reach) continue
            val argument = 2 * cutoff * x
            val sinc = if (argument == 0.0) 1.0 else sin(PI * argument) / (PI * argument)
            val window = 0.42 + 0.5 * cos(PI * x / reach) + 0.08 * cos(2 * PI * x / reach)
            table[index] = (2 * cutoff * sinc * window).toFloat()
        }
    }

    fun process(input: FloatArray, count: Int = input.size): FloatArray {
        require(count in 0..input.size) { "The sample count is out of range" }
        append(input, count)
        consumed += count
        return drain(limit = Long.MAX_VALUE)
    }

    fun finish(): FloatArray {
        append(FloatArray(margin * 2), margin * 2)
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
        var output = FloatArray(((size - position) / step).toInt().coerceAtLeast(0) + 1)
        var written = 0
        while (produced < limit && position + reach < size - 1) {
            if (written == output.size) output = output.copyOf(output.size * 2)
            output[written++] = sample(position)
            produced++
            position += step
        }
        val keep = floor(position - margin).toInt().coerceAtLeast(0)
        if (keep > 0) {
            pending.copyInto(pending, 0, keep, size)
            size -= keep
            position -= keep
        }
        return output.copyOf(written)
    }

    private fun sample(center: Double): Float {
        val first = ceil(center - reach).toInt().coerceAtLeast(0)
        val last = floor(center + reach).toInt().coerceAtMost(size - 1)
        var sum = 0f
        for (index in first..last) {
            val offset = abs(center - index) * PHASES
            val whole = offset.toInt()
            if (whole + 1 >= table.size) continue
            val fraction = (offset - whole).toFloat()
            val weight = table[whole] + (table[whole + 1] - table[whole]) * fraction
            sum += pending[index] * weight
        }
        return sum
    }

    private companion object {
        const val PASSBAND = 0.92
        const val ZERO_CROSSINGS = 16.0
        const val PHASES = 256
        const val BLOCK = 8_192
    }
}
