package so.cap.kit

import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable

@Serializable
enum class CutKind {
    @SerialName("silence") SILENCE,
    @SerialName("filler") FILLER,
}

@Serializable
data class Cut(
    val start: Double,
    val end: Double,
    val kind: CutKind,
    val label: String,
    val remove: Boolean,
    val uncertain: Boolean = false,
) {
    val range: EditRange
        get() = EditRange(start, end)
}

object CutList {
    const val FILLER_REACH = 0.05
    const val LONGEST_UNTIMED_FILLER = 1.0

    fun build(
        timeline: EditTimeline,
        silences: List<EditRange>,
        words: List<SpokenWord>,
        removeFillers: Boolean,
    ): List<Cut> {
        val cuts = mutableListOf<Cut>()
        for (silence in silences) {
            for (piece in kept(timeline, silence)) {
                cuts += Cut(piece.start, piece.end, CutKind.SILENCE, "", remove = true)
            }
        }
        words.forEachIndexed { index, word ->
            if (!word.filler) return@forEachIndexed
            val previous = words.getOrNull(index - 1)
            val next = words.getOrNull(index + 1)
            val earliest = previous?.end ?: 0.0
            val latest = next?.start ?: timeline.sourceDuration
            if (word.end <= word.start) {
                val placed =
                    previous?.timed != false &&
                        next?.timed != false &&
                        latest - earliest in EditTimeline.MINIMUM_CLIP..LONGEST_UNTIMED_FILLER
                if (placed) {
                    for (piece in kept(timeline, EditRange(earliest, latest))) {
                        cuts +=
                            Cut(piece.start, piece.end, CutKind.FILLER, word.text, removeFillers)
                    }
                } else if (timeline.clipIndex(word.start) != null) {
                    cuts +=
                        Cut(
                            word.start,
                            word.start,
                            CutKind.FILLER,
                            word.text,
                            remove = false,
                            uncertain = true,
                        )
                }
                return@forEachIndexed
            }
            val start = maxOf(earliest, word.start - FILLER_REACH)
            val end = minOf(latest, word.end + FILLER_REACH)
            if (end - start < EditTimeline.MINIMUM_CLIP) return@forEachIndexed
            for (piece in kept(timeline, EditRange(start, end))) {
                cuts += Cut(piece.start, piece.end, CutKind.FILLER, word.text, removeFillers)
            }
        }
        return cuts.sortedBy { it.start }
    }

    fun removedSeconds(cuts: List<Cut>): Double {
        var total = 0.0
        var reach = Double.NEGATIVE_INFINITY
        for (cut in cuts.filter { it.remove }.sortedBy { it.start }) {
            val start = maxOf(cut.start, reach)
            if (cut.end > start) total += cut.end - start
            reach = maxOf(reach, cut.end)
        }
        return total
    }

    private val SpokenWord.timed: Boolean
        get() = end > start

    private fun kept(timeline: EditTimeline, range: EditRange): List<EditRange> =
        timeline.clips.mapNotNull { clip ->
            val start = maxOf(clip.start, range.start)
            val end = minOf(clip.end, range.end)
            if (end - start >= EditTimeline.MINIMUM_CLIP) EditRange(start, end) else null
        }
}
