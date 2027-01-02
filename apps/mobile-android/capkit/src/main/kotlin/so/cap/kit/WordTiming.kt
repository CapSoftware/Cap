package so.cap.kit

import kotlin.math.abs
import kotlin.math.roundToInt

data class HeardWord(
    val text: String,
    val first: Double,
    val last: Double,
    val confidence: Double,
)

/**
 * Whisper knows a moment inside each word, not where the word begins or ends. This moves the edges
 * to the sound: into the silence between two words when there is one, otherwise to the quietest
 * instant just before the next word.
 */
object WordTiming {
    private const val SHORTEST_GAP = 3
    private const val SAME_MOMENT = 1
    private const val REACH = 28
    private const val ONSET = 14
    private const val CLOSEST = 2
    private const val DISTANCE_COST = 0.35

    fun align(
        words: List<HeardWord>,
        sound: SoundLevels,
        from: Double = 0.0,
        until: Double = sound.duration,
    ): List<SpokenWord> {
        if (words.isEmpty()) return emptyList()
        val threshold = Silence.threshold(sound)
        val floor = frame(from).coerceIn(0, sound.count)
        val ceiling = frame(until).coerceIn(floor, sound.count)
        val starts = DoubleArray(words.size)
        val ends = DoubleArray(words.size)
        for (index in 0..words.size) {
            val low = if (index == 0) floor else frame(words[index - 1].last)
            val high = if (index == words.size) ceiling else frame(words[index].first)
            val gap =
                boundary(
                    sound,
                    threshold,
                    low.coerceIn(floor, ceiling),
                    high.coerceIn(floor, ceiling),
                    leading = index == 0,
                    trailing = index == words.size,
                )
            if (index > 0) ends[index - 1] = gap.first * SoundLevels.STEP
            if (index < words.size) starts[index] = gap.last * SoundLevels.STEP
        }
        return words.mapIndexed { index, word ->
            val start = if (index == 0) starts[0] else maxOf(starts[index], ends[index - 1])
            SpokenWord(word.text, start, maxOf(start, ends[index]), word.confidence)
        }
    }

    private fun boundary(
        sound: SoundLevels,
        threshold: Double,
        low: Int,
        high: Int,
        leading: Boolean,
        trailing: Boolean,
    ): IntRange {
        if (high - low <= SAME_MOMENT) return low..low
        val silence = longestSilence(sound, threshold, low, high)
        return when {
            silence != null -> silence
            leading -> low..low
            trailing -> high..high
            else -> quietest(sound, low, high).let { it..it }
        }
    }

    private fun longestSilence(
        sound: SoundLevels,
        threshold: Double,
        low: Int,
        high: Int,
    ): IntRange? {
        var best: IntRange? = null
        var longest = SHORTEST_GAP
        var index = low
        while (index < high) {
            if (sound.decibels(index) >= threshold) {
                index++
                continue
            }
            val start = index
            while (index < high && sound.decibels(index) < threshold) index++
            if (index - start >= longest) {
                longest = index - start
                best = start..index
            }
        }
        return best
    }

    private fun quietest(sound: SoundLevels, low: Int, high: Int): Int {
        val first = maxOf(low + 1, high - REACH)
        val last = maxOf(first, high - CLOSEST)
        return (first..last).minBy { frame ->
            val near = maxOf(low, frame - 1)..minOf(sound.count - 1, frame + 1)
            near.sumOf { sound.decibels(it) } / near.count() +
                abs(frame - (high - ONSET)) * DISTANCE_COST
        }
    }

    private fun frame(time: Double): Int = (time / SoundLevels.STEP).roundToInt()
}
