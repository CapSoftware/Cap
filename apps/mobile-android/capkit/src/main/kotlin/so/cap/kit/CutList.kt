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
) {
    val range: EditRange
        get() = EditRange(start, end)
}

object CutList {
    const val FILLER_REACH = 0.05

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
            val earliest = words.getOrNull(index - 1)?.end ?: 0.0
            val latest = words.getOrNull(index + 1)?.start ?: timeline.sourceDuration
            val start = maxOf(earliest, word.start - FILLER_REACH)
            val end = minOf(latest, word.end + FILLER_REACH)
            if (end - start < EditTimeline.MINIMUM_CLIP) return@forEachIndexed
            for (piece in kept(timeline, EditRange(start, end))) {
                cuts += Cut(piece.start, piece.end, CutKind.FILLER, word.text, removeFillers)
            }
        }
        return cuts.sortedBy { it.start }
    }

    private fun kept(timeline: EditTimeline, range: EditRange): List<EditRange> =
        timeline.clips.mapNotNull { clip ->
            val start = maxOf(clip.start, range.start)
            val end = minOf(clip.end, range.end)
            if (end - start >= EditTimeline.MINIMUM_CLIP) EditRange(start, end) else null
        }
}
