package so.cap.kit

import java.util.NavigableSet
import kotlin.math.abs
import kotlin.math.ceil
import kotlin.math.floor
import kotlin.math.max
import kotlin.math.min

/**
 * Which pictures to have ready for a finger on the film, on the grid of [FilmstripPlan]. A drag
 * moves about a sixteenth of a second of video in one refresh of the screen.
 */
object ScrubPlan {
    const val STEP = FilmstripPlan.SLOTS_PER_SECOND / 16

    /**
     * The nearest of [slots] to show for [time] while the picture of [shown] is up. One from past
     * the hand is only for a hand on its way back from further on, so the picture never overtakes a
     * finger that moves forward.
     */
    fun best(slots: NavigableSet<Int>, time: Double, shown: Double): Int? {
        val at = time * FilmstripPlan.SLOTS_PER_SECOND
        val before = slots.floor(floor(at + STEP / 2.0).toInt())
        val after = slots.higher(before ?: -1)?.takeIf { FilmstripPlan.time(it) < shown }
        return listOfNotNull(before, after).minByOrNull { abs(it - at) }
    }

    /** Slots to read together. [areKeys] are key frames, which need no other frame. */
    class Read(val slots: List<Int>, val areKeys: Boolean)

    /**
     * The next slots to read, in order. First the key frames for a long way around the hand [at],
     * which are quick to get and enough for a finger that moves fast. Then all that is missing from
     * the group of frames nearest the hand, because reaching one of them costs as much as reading
     * them all. [group] is the time in microseconds of the key frame a slot depends on, and [reach]
     * how many seconds either side of the hand to have all of.
     */
    fun next(
        duration: Double,
        at: Double,
        has: (Int) -> Boolean,
        group: (Int) -> Long,
        reach: Int = REACH,
    ): Read? {
        val last = floor(duration * FilmstripPlan.SLOTS_PER_SECOND / STEP).toInt() * STEP
        val middle = FilmstripPlan.slot(min(at, duration), STEP)
        fun around(seconds: Int): IntRange {
            val reach = seconds * FilmstripPlan.SLOTS_PER_SECOND
            return max(0, middle - reach)..min(last, middle + reach)
        }
        val keys =
            around(KEY_REACH)
                .step(FilmstripPlan.SLOTS_PER_SECOND)
                .map { keySlot(group(it)) }
                .distinct()
                .filterNot { it > last || has(it) }
                .sortedBy { abs(it - middle) }
                .take(KEYS_AT_ONCE)
        if (keys.isNotEmpty()) return Read(keys.sorted(), areKeys = true)
        return groupAt(middle, around(reach), has, group)?.let { Read(it, areKeys = false) }
    }

    /** The first slot that shows the key frame at [micros]. */
    private fun keySlot(micros: Long): Int =
        ceil(micros * FilmstripPlan.SLOTS_PER_SECOND / 1e6 / STEP).toInt() * STEP

    private fun groupAt(
        middle: Int,
        range: IntRange,
        has: (Int) -> Boolean,
        group: (Int) -> Long,
    ): List<Int>? {
        val nearest =
            range.step(STEP).filterNot(has).minByOrNull { abs(it - middle) } ?: return null
        val sync = group(nearest)
        fun run(step: Int) =
            generateSequence(nearest + step) { it + step }
                .takeWhile { it in range && group(it) == sync }
                .filterNot(has)
                .toList()
        return run(-STEP).asReversed() + nearest + run(STEP)
    }

    /** Seconds either side of the hand, for somebody who is moving about in the video. */
    const val REACH = 12

    /** Enough for a first drag across a phone, for somebody who has only looked so far. */
    const val FIRST_REACH = 4

    private const val KEY_REACH = 40

    private const val KEYS_AT_ONCE = 8
}
