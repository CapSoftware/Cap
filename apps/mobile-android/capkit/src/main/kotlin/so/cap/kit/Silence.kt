package so.cap.kit

import kotlin.math.log10
import kotlin.math.roundToInt
import kotlin.math.sqrt

data class SilenceSettings(
    val frame: Double = 0.02,
    val minimum: Double = 0.6,
    val padding: Double = 0.15,
    val margin: Double = 10.0,
    val quietest: Double = -55.0,
    val loudest: Double = -30.0,
    val blip: Double = 0.06,
)

object Silence {
    fun detect(
        samples: FloatArray,
        rate: Int,
        settings: SilenceSettings = SilenceSettings(),
    ): List<EditRange> {
        val frame = (rate * settings.frame).toInt().coerceAtLeast(1)
        val count = samples.size / frame
        if (count == 0) return emptyList()
        val levels = DoubleArray(count) { index -> level(samples, index * frame, frame) }
        val floor = levels.sortedArray()[count / 10]
        val threshold = (floor + settings.margin).coerceIn(settings.quietest, settings.loudest)
        val silent = BooleanArray(count) { levels[it] < threshold }
        val blip = (settings.blip / settings.frame).roundToInt()
        var index = 0
        while (index < count) {
            if (silent[index]) {
                index++
                continue
            }
            var end = index
            while (end < count && !silent[end]) end++
            if (end - index <= blip && index > 0 && end < count) {
                for (filled in index until end) silent[filled] = true
            }
            index = end
        }
        val duration = samples.size.toDouble() / rate
        val ranges = mutableListOf<EditRange>()
        index = 0
        while (index < count) {
            if (!silent[index]) {
                index++
                continue
            }
            var end = index
            while (end < count && silent[end]) end++
            val start = index * settings.frame
            val stop = if (end == count) duration else end * settings.frame
            if (stop - start >= settings.minimum) {
                val from = if (index == 0) 0.0 else start + settings.padding
                val to = if (end == count) duration else stop - settings.padding
                if (to - from >= EditTimeline.MINIMUM_CLIP) ranges += EditRange(from, to)
            }
            index = end
        }
        return ranges
    }

    private fun level(samples: FloatArray, from: Int, length: Int): Double {
        var sum = 0.0
        for (index in from until from + length) sum += samples[index].toDouble() * samples[index]
        val rms = sqrt(sum / length)
        return if (rms <= 1e-5) -100.0 else 20 * log10(rms)
    }
}
