package so.cap.kit

import kotlin.math.abs
import kotlin.math.min

/**
 * Pulls a dragged time onto the nearest target and holds it there until the finger is clearly past,
 * so one detent is felt per target and the edge never chatters between two. Targets that are close
 * together pull less, so that zoomed out there is always a way to stop between them.
 */
class TimelineSnap(targets: List<Double>, private val origin: Double) {
    private val targets = targets.distinct().sorted()

    var held: Double? = null
        private set

    /** True when the last [snap] landed on a target it was not already on. */
    var landed = false
        private set

    fun snap(time: Double, reach: Double): Double {
        val previous = held
        landed = false
        if (previous != null && abs(time - previous) <= reach(previous, time, reach) * RELEASE)
            return previous
        val nearest =
            targets
                .minByOrNull { abs(it - time) }
                ?.takeIf { abs(it - time) <= reach(it, time, reach) }
        held = nearest
        landed = nearest != null && nearest != previous && nearest != origin
        return nearest ?: time
    }

    private fun reach(target: Double, time: Double, most: Double): Double {
        val at = targets.binarySearch(target)
        val next = targets.getOrNull(if (time < target) at - 1 else at + 1) ?: return most
        return min(most, abs(next - target) * SHARE)
    }

    private companion object {
        const val RELEASE = 1.5
        const val SHARE = 0.2
    }
}

object TimelineTargets {
    /** Where a clip edge likes to land, in source time. */
    fun trim(
        timeline: EditTimeline,
        clip: Int,
        edge: TrimEdge,
        playhead: Double,
        zooms: List<ZoomSegment>,
        silences: List<EditRange>,
    ): List<Double> {
        val span = timeline.spans[clip]
        val opposite = if (edge == TrimEdge.START) span.source.end else span.source.start
        val from = timeline.earliestStart(clip)
        val to = timeline.latestEnd(clip)
        val wanted = buildList {
            add(from)
            add(to)
            add(if (edge == TrimEdge.START) span.source.start else span.source.end)
            if (playhead in span.start..span.end) add(span.sourceAt(playhead))
            for (zoom in zooms) {
                if (zoom.start in span.start..span.end) add(span.sourceAt(zoom.start))
                if (zoom.end in span.start..span.end) add(span.sourceAt(zoom.end))
            }
            for (silence in silences) {
                add(silence.start)
                add(silence.end)
            }
        }
        return wanted.filter {
            it in from..to &&
                if (edge == TrimEdge.START) it <= opposite - EditTimeline.MINIMUM_CLIP
                else it >= opposite + EditTimeline.MINIMUM_CLIP
        }
    }

    /** Where a block above the film likes to land, in the finished video's time. */
    fun block(
        timeline: EditTimeline,
        blocks: List<EditRange>,
        moving: Int,
        playhead: Double,
        silences: List<EditRange>,
    ): List<Double> = buildList {
        add(0.0)
        add(timeline.outputDuration)
        add(playhead)
        for (span in timeline.spans) {
            add(span.start)
            for (silence in silences) {
                if (silence.start > span.source.start && silence.start < span.source.end)
                    add(span.outputAt(silence.start))
                if (silence.end > span.source.start && silence.end < span.source.end)
                    add(span.outputAt(silence.end))
            }
        }
        blocks.forEachIndexed { index, block ->
            if (index == moving) return@forEachIndexed
            add(block.start)
            add(block.end)
        }
    }
}

/** Moving, or resizing one end of, a block that may not run into its neighbours. */
class BlockDrag(
    val part: Part,
    private val block: EditRange,
    private val earliest: Double,
    private val latest: Double,
    private val minimum: Double,
    private val grabbed: Double,
) {
    enum class Part {
        START,
        BODY,
        END,
    }

    /**
     * [snap] is asked for the edges a finger at [finger] would give; a body snaps by either end.
     */
    fun moved(finger: Double, snap: (Double) -> Double): EditRange {
        val shift = finger - grabbed
        return when (part) {
            Part.START ->
                block.copy(start = held(snap(block.start + shift), earliest, block.end - minimum))
            Part.END ->
                block.copy(end = held(snap(block.end + shift), block.start + minimum, latest))
            Part.BODY -> {
                val start = block.start + shift
                val byStart = snap(start)
                val byEnd = snap(start + block.duration) - block.duration
                val snapped =
                    when {
                        byStart == start -> byEnd
                        byEnd == start -> byStart
                        abs(byStart - start) <= abs(byEnd - start) -> byStart
                        else -> byEnd
                    }
                val from = held(snapped, earliest, latest - block.duration)
                EditRange(from, from + block.duration)
            }
        }
    }

    private fun held(value: Double, low: Double, high: Double) = maxOf(low, minOf(value, high))
}

/** Which neighbour a lifted clip has moved past, when every clip is drawn as an equal tile. */
class ClipShuffle(count: Int, val lifted: Int, private val pitch: Double) {
    private val order = (0 until count).toMutableList()

    val slots: List<Int>
        get() = order

    val slot: Int
        get() = order.indexOf(lifted)

    /** [offset] is how far the tile has moved from its first slot. True when the order changed. */
    fun drag(offset: Double): Boolean {
        val target = Math.round(lifted + offset / pitch).toInt().coerceIn(0, order.lastIndex)
        if (target == slot) return false
        order.remove(lifted)
        order.add(target, lifted)
        return true
    }
}
