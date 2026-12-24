package so.cap.kit

import kotlin.math.max
import kotlin.math.min

/**
 * The film between two versions of a cut. Removed parts shrink to nothing and returning ones grow,
 * while the picture under the hand stays put as long as it is in both versions.
 *
 * Positions are in the finished video's time, so at progress 1 they are exactly [timeline]'s own.
 */
class FilmFold
private constructor(
    val timeline: EditTimeline,
    private val pieces: List<Piece>,
    private val handFrom: Hand,
    private val handTo: Hand,
) {
    /** [part] is the clip it belongs to in the new version, or -1 once it is on its way out. */
    class Piece
    internal constructor(
        val source: EditRange,
        val part: Int,
        internal val from: Double,
        internal val to: Double,
    ) {
        fun presence(progress: Double): Double = from + (to - from) * progress

        internal fun width(progress: Double) = source.duration * presence(progress)
    }

    /** A place on the film, and how far off its end it was when that place is not on the film. */
    private class Hand(val source: Double, val beyond: Double)

    constructor(
        timeline: EditTimeline,
        time: Double,
    ) : this(timeline, whole(timeline), timeline.hand(time), timeline.hand(time))

    val size: Int
        get() = pieces.size

    fun piece(index: Int): Piece = pieces[index]

    /** Where each piece starts, plus the end of the last one, written into [into]. */
    fun positions(progress: Double, into: DoubleArray) {
        var at = 0.0
        for (index in pieces.indices) {
            into[index] = at
            at += pieces[index].width(progress)
        }
        into[pieces.size] = at
    }

    fun length(progress: Double): Double = pieces.sumOf { it.width(progress) }

    /**
     * An edge that was at the source time [from] and is on its way to [to]. Film that closes or
     * opens between the two carries it along.
     */
    fun edge(from: Double, to: Double, progress: Double): Double {
        val left = place(to, 1.0) - place(from, 1.0)
        return place(from, progress) + left * progress
    }

    fun hand(progress: Double): Double {
        val from = position(handFrom, progress)
        val to = position(handTo, progress)
        return from + (to - from) * progress
    }

    private fun position(hand: Hand, progress: Double): Double {
        var at = 0.0
        for (piece in pieces) {
            if (hand.source < piece.source.start) break
            val presence = piece.presence(progress)
            if (hand.source <= piece.source.end) {
                at += (hand.source - piece.source.start) * presence
                break
            }
            at += piece.source.duration * presence
        }
        return at + hand.beyond
    }

    /** Where [source] is on the film, or would be if its part is not on it. */
    fun place(source: Double, progress: Double): Double = position(Hand(source, 0.0), progress)

    /** Whether [removed] is only now on its way out, so nothing marked it before. */
    fun isLeaving(removed: EditRange): Boolean = pieces.any {
        it.part < 0 && it.from > 0 && it.source.start < removed.end && it.source.end > removed.start
    }

    /** The fold to [next], from how this one looks at [progress] with the hand at [from]. */
    fun towards(
        next: EditTimeline,
        time: Double,
        progress: Double,
        from: Double = hand(progress),
    ): FilmFold {
        val edges = sortedSetOf<Double>()
        for (piece in pieces) {
            edges += piece.source.start
            edges += piece.source.end
        }
        for (clip in next.clips) {
            edges += clip.start
            edges += clip.end
        }
        val folded = mutableListOf<Piece>()
        edges.zipWithNext { start, end ->
            val middle = (start + end) / 2
            val before = pieces.firstOrNull { middle > it.source.start && middle < it.source.end }
            val part = next.clips.indexOfFirst { middle > it.start && middle < it.end }
            val was = before?.presence(progress) ?: 0.0
            val to = if (part >= 0) 1.0 else 0.0
            if (was > 0 || to > 0) folded += Piece(EditRange(start, end), part, was, to)
        }
        return FilmFold(next, folded, handAt(from, progress), next.hand(time))
    }

    private fun handAt(position: Double, progress: Double): Hand {
        val end = length(progress)
        val on = max(0.0, min(position, end))
        var at = 0.0
        for (piece in pieces) {
            val width = piece.width(progress)
            if (width > 0 && on <= at + width) {
                val source = piece.source.start + (on - at) / piece.presence(progress)
                return Hand(source, position - on)
            }
            at += width
        }
        return Hand(pieces.lastOrNull()?.source?.end ?: 0.0, position - on)
    }

    private companion object {
        fun whole(timeline: EditTimeline) =
            timeline.clips.mapIndexed { index, clip -> Piece(clip, index, 1.0, 1.0) }

        fun EditTimeline.hand(time: Double): Hand {
            val on = max(0.0, min(time, outputDuration))
            return Hand(sourceTime(on), time - on)
        }
    }
}
