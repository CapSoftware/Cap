package so.cap.kit

import kotlin.math.ceil

/** Where someone speaks, phrase by phrase, known long before what they say is. */
object SpeechBursts {
    private const val SHORTEST_GAP = 0.12
    private const val SHORTEST_BURST = 0.08
    private const val LONGEST_BURST = 1.6

    fun find(sound: SoundLevels): List<EditRange> {
        val threshold = Silence.threshold(sound)
        val bursts = mutableListOf<EditRange>()
        var start = -1
        var end = -1
        for (frame in 0 until sound.count) {
            if (sound.decibels(frame) < threshold) continue
            if (start >= 0 && (frame - end) * SoundLevels.STEP > SHORTEST_GAP) {
                bursts += burst(start, end)
                start = frame
            }
            if (start < 0) start = frame
            end = frame + 1
        }
        if (start >= 0) bursts += burst(start, end)
        return bursts.flatMap(::parts).filter { it.duration >= SHORTEST_BURST }
    }

    private fun burst(start: Int, end: Int) =
        EditRange(start * SoundLevels.STEP, end * SoundLevels.STEP)

    private fun parts(burst: EditRange): List<EditRange> {
        val count = ceil(burst.duration / LONGEST_BURST).toInt().coerceAtLeast(1)
        val length = burst.duration / count
        return List(count) {
            EditRange(burst.start + it * length, burst.start + (it + 1) * length)
        }
    }
}
