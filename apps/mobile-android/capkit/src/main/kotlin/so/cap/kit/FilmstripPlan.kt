package so.cap.kit

import kotlin.math.ceil
import kotlin.math.floor
import kotlin.math.max
import kotlin.math.min
import kotlin.math.roundToInt

/**
 * Frames of the filmstrip are kept on a grid of 1/32 s slots. A level uses every 2^n-th slot, so a
 * frame fetched for a zoomed out strip is used again when the strip is zoomed in.
 */
object FilmstripPlan {
    const val SLOTS_PER_SECOND = 32
    const val COARSEST = 1 shl 12

    fun time(slot: Int): Double = slot.toDouble() / SLOTS_PER_SECOND

    /** The widest level whose frames are no further apart than [seconds]. */
    fun step(seconds: Double): Int {
        val slots = seconds * SLOTS_PER_SECOND
        if (!(slots > 1)) return 1
        return Integer.highestOneBit(min(slots, COARSEST.toDouble()).toInt())
    }

    fun slot(time: Double, step: Int): Int =
        (max(0.0, time) * SLOTS_PER_SECOND / step).roundToInt() * step

    /** A level coarse enough that the whole video is a handful of frames. */
    fun overview(duration: Double): Int {
        var step = 1
        while (step < COARSEST && duration * SLOTS_PER_SECOND / step > OVERVIEW_FRAMES) step *= 2
        return step
    }

    /**
     * Slots still missing, most useful first: the first few on screen, so that a film never seen
     * before starts where it is looked at, then an overview of everything, what is on screen from
     * the middle out, the screen either side and the rest of the film at this level.
     */
    fun missing(
        duration: Double,
        visible: List<EditRange>,
        step: Int,
        clips: List<EditRange>,
        limit: Int,
        has: (Int) -> Boolean,
        stored: (Int) -> Boolean = has,
    ): List<Int> {
        if (!(duration > 0)) return emptyList()
        val wanted = LinkedHashSet<Int>()
        fun add(from: Double, to: Double, step: Int, centre: Double, held: (Int) -> Boolean = has) {
            val first = ceil(max(0.0, from) * SLOTS_PER_SECOND / step).toInt()
            val last = floor(min(duration, to) * SLOTS_PER_SECOND / step).toInt()
            if (first > last) return
            val middle = slot(centre, step) / step
            (first..last)
                .sortedBy { if (it >= middle) (it - middle) * 2 else (middle - it) * 2 - 1 }
                .forEach { if (!held(it * step)) wanted += it * step }
        }
        if (!has(0)) {
            wanted += 0
            for (range in visible) add(range.start, range.end, step, (range.start + range.end) / 2)
            return wanted.take(limit)
        }
        val overview = overview(duration)
        add(0.0, duration, overview, 0.0)
        if (wanted.isNotEmpty()) return wanted.sortedByDescending(Integer::lowestOneBit).take(limit)
        val span = visible.sumOf { it.duration }
        for (range in visible) add(range.start, range.end, step, (range.start + range.end) / 2)
        if (wanted.isNotEmpty()) return wanted.take(limit)
        for (range in visible) {
            add(range.start - span, range.end + span, step, (range.start + range.end) / 2)
        }
        if (wanted.isNotEmpty()) return wanted.take(limit)
        val centre = visible.firstOrNull()?.start ?: 0.0
        val film = max(step, step(duration / FILM_FRAMES))
        for (clip in clips) add(clip.start, clip.end, film, centre, stored)
        return wanted.take(limit)
    }

    private const val OVERVIEW_FRAMES = 12
    private const val FILM_FRAMES = 300
}
