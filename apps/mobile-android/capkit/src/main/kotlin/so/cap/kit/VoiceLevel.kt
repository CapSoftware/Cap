package so.cap.kit

import kotlin.math.log10
import kotlin.math.sqrt

object VoiceLevel {
    private const val QUIET_DB = -48f
    private const val LOUD_DB = -12f
    private const val FULL_SCALE = 32_768.0

    /** How loud 16-bit little-endian PCM is, from 0 (a quiet room) to 1 (speaking up close). */
    fun of(pcm: ByteArray, count: Int = pcm.size): Float {
        val samples = count / 2
        if (samples == 0) return 0f
        var sum = 0.0
        for (index in 0 until samples) {
            val sample = (pcm[index * 2].toInt() and 0xFF) or (pcm[index * 2 + 1].toInt() shl 8)
            sum += sample.toDouble() * sample
        }
        val loudness = sqrt(sum / samples) / FULL_SCALE
        if (loudness <= 0.0) return 0f
        val decibels = 20 * log10(loudness).toFloat()
        return ((decibels - QUIET_DB) / (LOUD_DB - QUIET_DB)).coerceIn(0f, 1f)
    }
}

/** The last [size] levels, newest first, read while drawing without allocating. */
class VoiceTrail(val size: Int) {
    private val levels = FloatArray(size)
    private var head = 0
    private var last = 0f
    private var heard = 0

    val isStill: Boolean
        get() = heard == 0

    fun push(level: Float) {
        last = if (level >= last) level else maxOf(level, last * RELEASE)
        if (last < SILENT) last = 0f
        head = (head + size - 1) % size
        if (levels[head] > 0f) heard--
        if (last > 0f) heard++
        levels[head] = last
    }

    fun clear() {
        levels.fill(0f)
        last = 0f
        heard = 0
    }

    operator fun get(age: Int): Float = if (age in 0 until size) levels[(head + age) % size] else 0f

    /** Between samples, so a level can travel smoothly over marks that are not one sample apart. */
    fun at(age: Float): Float {
        val index = age.toInt()
        val share = age - index
        return this[index] * (1f - share) + this[index + 1] * share
    }

    private companion object {
        const val RELEASE = 0.86f
        const val SILENT = 0.02f
    }
}
