package so.cap.kit

import kotlin.math.abs
import kotlin.math.floor
import kotlin.math.max
import kotlin.math.min
import kotlin.math.sqrt

/**
 * The loudest moments of a recording, [RATE] a second, with coarser copies for zoomed out views.
 */
class AudioPeaks(val levels: ByteArray) {
    private val pyramid: List<ByteArray> = buildList {
        add(levels)
        while (last().size > 1) {
            val finer = last()
            add(
                ByteArray((finer.size + 1) / 2) { index ->
                    val a = finer[index * 2].toInt() and 0xFF
                    val b = (finer.getOrNull(index * 2 + 1)?.toInt() ?: 0) and 0xFF
                    max(a, b).toByte()
                }
            )
        }
    }

    val duration: Double
        get() = levels.size.toDouble() / RATE

    /** The loudest level in a stretch, from 0 to 1. Costs the same at any zoom. */
    fun peak(from: Double, to: Double): Float {
        if (levels.isEmpty() || to <= 0 || from >= duration) return 0f
        var first = (max(0.0, from) * RATE).toInt()
        var last = max(first, (to * RATE).toInt() - 1)
        var level = 0
        while (last - first > 3 && level < pyramid.lastIndex) {
            first = first shr 1
            last = last shr 1
            level++
        }
        val values = pyramid[level]
        var loudest = 0
        for (index in min(first, values.lastIndex)..min(last, values.lastIndex)) {
            loudest = max(loudest, values[index].toInt() and 0xFF)
        }
        return loudest / 255f
    }

    /** The level at one moment, for views closer in than the levels themselves. */
    fun level(at: Double): Float {
        val position = at * RATE - 0.5
        val first = floor(position).toInt()
        val share = (position - first).toFloat()
        return amount(first) * (1 - share) + amount(first + 1) * share
    }

    private fun amount(index: Int): Float =
        if (index in levels.indices) (levels[index].toInt() and 0xFF) / 255f else 0f

    /** Pauses long enough to cut on. The threshold follows the recording's own noise floor. */
    val pauses: List<EditRange> by lazy {
        if (levels.size < RATE) return@lazy emptyList()
        val sorted = IntArray(levels.size) { levels[it].toInt() and 0xFF }.apply { sort() }
        val floor = sorted[sorted.size / 10]
        val loud = sorted[sorted.size * 95 / 100]
        if (loud - floor < QUIETEST_SPREAD) return@lazy emptyList()
        val threshold = floor + (loud - floor) * PAUSE_LEVEL
        val found = mutableListOf<EditRange>()
        var start = -1
        for (index in 0..levels.size) {
            val quiet = index < levels.size && (levels[index].toInt() and 0xFF) <= threshold
            if (quiet && start < 0) start = index
            if (!quiet && start >= 0) {
                if (index - start >= SHORTEST_PAUSE * RATE)
                    found += EditRange(start.toDouble() / RATE, index.toDouble() / RATE)
                start = -1
            }
        }
        found
    }

    class Builder(private val sampleRate: Int, private val channels: Int) {
        private var levels = ByteArray(RATE * 60)
        private var size = 0
        private var seen = 0L
        private var loudest = 0

        fun add(samples: ShortArray, count: Int) {
            var index = 0
            while (index < count) {
                val value = abs(samples[index].toInt())
                if (value > loudest) loudest = value
                index++
                if (index % channels == 0) {
                    seen++
                    if (seen * RATE >= (size + 1).toLong() * sampleRate) close()
                }
            }
        }

        fun build(): AudioPeaks = AudioPeaks(levels.copyOf(size))

        private fun close() {
            if (size == levels.size) levels = levels.copyOf(size * 2)
            levels[size++] = (sqrt(min(1f, loudest / 32767f)) * 255).toInt().toByte()
            loudest = 0
        }
    }

    companion object {
        const val RATE = 50
        private const val PAUSE_LEVEL = 0.18
        private const val SHORTEST_PAUSE = 0.35
        private const val QUIETEST_SPREAD = 20
    }
}
