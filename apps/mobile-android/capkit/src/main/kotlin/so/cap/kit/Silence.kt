package so.cap.kit

import kotlin.math.roundToInt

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
        val levels =
            DoubleArray(samples.size / frame) { index -> level(samples, index * frame, frame) }
        return detect(levels, samples.size.toDouble() / rate, settings)
    }

    fun detect(sound: SoundLevels, settings: SilenceSettings = SilenceSettings()): List<EditRange> {
        val group = (settings.frame / SoundLevels.STEP).roundToInt().coerceAtLeast(1)
        val levels =
            DoubleArray(sound.count / group) { index ->
                var sum = 0.0
                for (part in index * group until (index + 1) * group) sum += sound.power(part)
                SoundLevels.decibels(sum / group)
            }
        return detect(levels, sound.duration, settings)
    }

    fun threshold(sound: SoundLevels, settings: SilenceSettings = SilenceSettings()): Double =
        if (sound.count == 0) settings.quietest
        else threshold(DoubleArray(sound.count) { sound.decibels(it) }, settings)

    private fun threshold(levels: DoubleArray, settings: SilenceSettings): Double =
        (levels.sortedArray()[levels.size / 10] + settings.margin).coerceIn(
            settings.quietest,
            settings.loudest,
        )

    private fun detect(
        levels: DoubleArray,
        duration: Double,
        settings: SilenceSettings,
    ): List<EditRange> {
        val count = levels.size
        if (count == 0) return emptyList()
        val threshold = threshold(levels, settings)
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
        return SoundLevels.decibels(sum / length)
    }
}
