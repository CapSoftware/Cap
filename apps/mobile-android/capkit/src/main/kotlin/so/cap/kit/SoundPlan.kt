package so.cap.kit

import kotlin.math.abs
import kotlin.math.max
import kotlin.math.min
import kotlin.math.roundToLong

/** A clip's sound in frames: [first] until [end] of the recording fill [length] frames. */
data class SoundRange(
    val first: Long,
    val end: Long,
    val length: Int,
    val speed: Double,
    /** Whether the sound before and after this piece belongs to another moment. */
    val cutBefore: Boolean,
    val cutAfter: Boolean,
)

/** Every piece ends where the picture of its clip ends, so rounding never adds up over cuts. */
fun soundPieces(timeline: EditTimeline, rate: Int): List<SoundRange> {
    val clips = timeline.clips
    val starts = timeline.outputStarts + timeline.outputDuration
    fun joins(a: EditRange?, b: EditRange?) =
        a != null && b != null && a.speed == b.speed && abs(b.start - a.end) < 1e-9
    return clips.mapIndexed { index, clip ->
        val before = clips.getOrNull(index - 1)
        val after = clips.getOrNull(index + 1)
        SoundRange(
            first = (clip.start * rate).roundToLong(),
            end = (clip.end * rate).roundToLong(),
            length =
                ((starts[index + 1] * rate).roundToLong() - (starts[index] * rate).roundToLong())
                    .toInt(),
            speed = clip.speed,
            cutBefore = before != null && !joins(before, clip),
            cutAfter = after != null && !joins(clip, after),
        )
    }
}

/** Packets [first] until [end] of an edit's sound. */
sealed interface SoundPart {
    val first: Int
    val end: Int
}

/** They are the recording's own, starting with its packet [from]. */
data class CopiedSound(override val first: Int, override val end: Int, val from: Int) : SoundPart

/** They have to be compressed: they hold a cut, or a clip at another speed. */
data class MadeSound(override val first: Int, override val end: Int) : SoundPart

/**
 * Which packets of an edit's sound can be the recording's own. A packet only sounds right after the
 * one it was compressed after, because each blends into the next. So around a cut a few are made
 * from the sound of both sides, and the first and last of those still hold the recording's sound
 * unchanged where they blend into its packets.
 *
 * Packets can't be split, so a clip after a cut can sound up to half a packet, a hundredth of a
 * second, away from its picture. That is far too little to notice and never adds up.
 */
class SoundPlan
private constructor(
    /** The frame of the edit its first packet starts at, which is never after the first frame. */
    val origin: Long,
    /** The clips, moved to where their packets are. Clips that play on are one piece. */
    val pieces: List<SoundRange>,
    val parts: List<SoundPart>,
    /** How many frames there are, which is less than the edit when the recording's sound ends. */
    val length: Long,
) {
    /** The first frame of packet [index]. */
    fun frame(index: Int): Long = origin + index.toLong() * PACKET

    /** Whether the recording's packets carry on into made ones at [index], or the other way. */
    val joins: List<Int>
        get() = parts.drop(1).map { it.first }

    companion object {
        const val PACKET = 1_024

        /** Packets of the recording around a made part that its encoder hears but doesn't make. */
        const val BEFORE = 3
        const val AFTER = 2

        /** Fewer than this aren't worth joining on both sides. */
        private const val FEWEST = 8

        /** Where an encoder's own first packet starts. */
        private const val ENCODED_ORIGIN = -2L * PACKET

        /**
         * Null when nothing can be copied. The recording has [packets], the first of which starts
         * at its frame [start]. Every cut has [fade] frames on both sides that change.
         */
        fun of(clips: List<SoundRange>, start: Long, packets: Int, fade: Int): SoundPlan? {
            val joined = joined(clips)
            val opening = joined.first()
            val leading = max(0, Math.floorDiv(opening.first - start, PACKET.toLong()) - 1)
            val opened = start + leading * PACKET - opening.first
            val opens = opening.speed == 1.0 && opened <= 0
            val origin = if (opens) opened else ENCODED_ORIGIN
            val total = joined.sumOf { it.length.toLong() }
            val needed = packetsIn(total - origin)

            val pieces = ArrayList<SoundRange>()
            val copies = ArrayList<CopiedSound>()
            var length = total
            var at = 0L
            joined.forEachIndexed { index, piece ->
                val until = at + piece.length
                if (piece.speed != 1.0) {
                    pieces += piece
                    at = until
                    return@forEachIndexed
                }
                // The recording's packet p is the edit's packet p + moved.
                val moved =
                    Math.round((start - origin + at - piece.first) / PACKET.toDouble()).toInt()
                val first = at - origin - moved.toLong() * PACKET + start
                val shifted = piece.copy(first = first, end = first + piece.length)
                val last = index == joined.lastIndex
                val from =
                    if (index == 0 && opens) 0 else max(packetsIn(at + fade - origin), moved + 1)
                val to =
                    if (last) min(needed, packets + moved)
                    else
                        min(
                            Math.floorDiv(until - fade - origin, PACKET.toLong()).toInt() - 1,
                            packets + moved - 1,
                        )
                if (to - from >= FEWEST) {
                    copies += CopiedSound(from, to, from - moved)
                    if (last) length = min(total, origin + to.toLong() * PACKET)
                    pieces += shifted
                } else pieces += piece
                at = until
            }
            if (copies.isEmpty()) return null
            return SoundPlan(origin, pieces, filled(copies, needed, length < total), length)
        }

        private fun packetsIn(frames: Long): Int =
            Math.floorDiv(frames + PACKET - 1, PACKET.toLong()).toInt()

        private fun filled(
            copies: List<CopiedSound>,
            needed: Int,
            endsEarly: Boolean,
        ): List<SoundPart> {
            val parts = ArrayList<SoundPart>()
            var next = 0
            for (copy in copies) {
                if (copy.first > next) parts += MadeSound(next, copy.first)
                parts += copy
                next = copy.end
            }
            if (next < needed && !endsEarly) parts += MadeSound(next, needed)
            return parts
        }

        private fun joined(clips: List<SoundRange>): List<SoundRange> {
            val joined = ArrayList<SoundRange>()
            for (clip in clips) {
                val last = joined.lastOrNull()
                if (last != null && !clip.cutBefore && clip.speed == 1.0)
                    joined[joined.lastIndex] =
                        last.copy(
                            end = clip.end,
                            length = last.length + clip.length,
                            cutAfter = clip.cutAfter,
                        )
                else joined += clip
            }
            return joined
        }

        /**
         * Whether [heard] is [wanted] but for what compressing costs. A join whose two sides don't
         * blend is off by about as much as there is to hear.
         */
        fun soundsAlike(wanted: ShortArray, heard: ShortArray): Boolean {
            var there = 0.0
            var off = 0.0
            for (at in wanted.indices) {
                val difference = (heard[at] - wanted[at]).toDouble()
                there += wanted[at].toDouble() * wanted[at]
                off += difference * difference
            }
            return off <= there / 8 + wanted.size * FAINT * FAINT
        }

        /** About what a quiet room sounds like. */
        private const val FAINT = 60.0
    }
}
