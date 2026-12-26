package so.cap.kit

import kotlin.math.abs
import kotlin.math.max
import kotlin.math.min
import so.cap.kit.HideTracker.State

/**
 * Reads the recording's frames between two times, stopping early when [read]'s callback says so.
 */
fun interface HideFrames {
    /**
     * Starts with the frame nearest to [from], or to [to] when [backwards], and hands them over in
     * playing order or its reverse.
     */
    suspend fun read(
        from: Double,
        to: Double,
        backwards: Boolean,
        each: (LumaFrame) -> Boolean,
    )

    /** Says that frames from [from] on are likely to be read next. */
    fun prepare(from: Double) = Unit

    /** Says that nothing is likely to be read soon. */
    fun release() = Unit
}

/** Where the thing being hidden was on screen before that. */
data class HideEarlier(val from: Double, val keys: List<HideKey>) {
    /**
     * A page is on screen for a moment before anyone can pause on it. What showed that briefly is
     * hidden without asking.
     */
    fun isBrief(area: HiddenArea): Boolean = area.start - from <= BRIEF

    private companion object {
        const val BRIEF = 0.6
    }
}

object HideFollowing {
    private class Sample(
        val time: Double,
        val box: HideBox,
        val state: State,
        val limits: HideLimits = HideLimits.NONE,
        val faint: Boolean = false,
    ) {
        val lost: Boolean
            get() = state == State.LOST

        val key: HideKey
            get() = HideKey(time, box, above = limits.above, below = limits.below)
    }

    /** Follows the box through frames as they come, and where it can be seen in each of them. */
    private class Walk(private val start: HideBox) {
        private val found = mutableListOf<Sample>()
        private var tracker: HideTracker? = null
        private var edges: HideEdges? = null
        private var clear: LumaFrame? = null
        private var place = start
        private var fading: HideFading? = null

        /** Whether it still shows. */
        fun add(frame: LumaFrame): Boolean {
            val following = tracker ?: HideTracker(frame, start).also { tracker = it }
            val state = if (found.isEmpty()) State.FOLLOWING else following.add(frame)
            (edges ?: HideEdges(frame, start).also { edges = it }).add(frame, following.box, state)
            if (state == State.FOLLOWING) {
                clear = frame
                place = following.box
                fading = null
            } else {
                val faint = fading ?: clear?.let { HideFading(it, place) }.also { fading = it }
                faint?.cover(frame, following.box, sure = state == State.CARRIED)?.let { cover ->
                    found += Sample(frame.time, cover, state, faint = true)
                    return true
                }
            }
            found += Sample(frame.time, following.box, state)
            return state != State.LOST
        }

        fun samples(): List<Sample> {
            val limits = edges?.limits() ?: return emptyList()
            return found.zip(limits) { sample, seen ->
                if (sample.faint) sample else Sample(sample.time, sample.box, sample.state, seen)
            }
        }
    }

    /** [report] gets the stretch of the recording that has been followed so far. */
    suspend fun follow(
        area: HiddenArea,
        frames: HideFrames,
        report: (EditRange) -> Unit = {},
    ): HidePath {
        val placed = area.placedKeys
        val first = placed.first()
        val last = placed.last()
        var from = first.time
        var to = first.time
        suspend fun run(start: HideKey, end: Double): List<Sample> =
            samples(start, end, frames) { reached ->
                from = min(from, reached)
                to = max(to, reached)
                report(EditRange(from, to))
            }
        val found = mutableListOf<Sample>()
        if (first.time > area.start) found += run(first, area.start)
        for ((key, next) in placed.zipWithNext()) found += between(key, next, ::run)
        if (last.time < area.end) found += run(last, area.end)
        return path(found, placed)
    }

    /** Follows all of [area], and what showed just before it, for when nobody is there to ask. */
    suspend fun whole(area: HiddenArea, frames: HideFrames): HiddenArea {
        val found = area.following(EditRange(area.start, area.end), follow(area, frames))
        val before = earlier(area, frames)?.takeIf { it.isBrief(area) } ?: return found
        return found.startingEarlier(before)
    }

    private suspend fun samples(
        from: HideKey,
        to: Double,
        frames: HideFrames,
        report: (Double) -> Unit,
    ): List<Sample> {
        val walk = Walk(from.box)
        frames.read(min(from.time, to), max(from.time, to), backwards = to < from.time) { frame ->
            walk.add(frame)
            report(frame.time)
            true
        }
        return settled(walk.samples())
    }

    /**
     * Two hand-placed keys are both right, so the way from the first must end at the second. When
     * it doesn't, something went wrong in between, and the way back from the second is walked too.
     * Where the two disagree, both places stay covered.
     */
    private suspend fun between(
        from: HideKey,
        to: HideKey,
        run: suspend (HideKey, Double) -> List<Sample>,
    ): List<Sample> {
        val there = run(from, to.time)
        val arrived = there.lastOrNull() ?: return emptyList()
        if (there.none { it.lost } && near(arrived.box, to.box)) return there
        val back = run(to, from.time)
        if (back.isEmpty()) return there
        val other = back.sortedBy { it.time }
        var index = 0
        return there.map { sample ->
            while (
                index < other.lastIndex &&
                    abs(other[index + 1].time - sample.time) <= abs(other[index].time - sample.time)
            ) index++
            val opposite = other[index]
            when {
                near(sample.box, opposite.box) ->
                    if (sample.lost && !opposite.lost) opposite else sample
                sample.lost && !opposite.lost -> Sample(sample.time, opposite.box, opposite.state)
                opposite.lost && !sample.lost -> sample
                else -> Sample(sample.time, sample.box.union(opposite.box), sample.state)
            }
        }
    }

    /** Looks back from where [area] was put at its start, for as long as the same thing shows. */
    suspend fun earlier(area: HiddenArea, frames: HideFrames): HideEarlier? {
        val first = area.placedKeys.first()
        val start = area.start
        if (first.time - start >= Hiding.SAME_MOMENT) return null
        val walk = Walk(first.box)
        frames.read(max(0.0, start - LOOK_BACK), start, backwards = true) {
            walk.add(it)
        }
        val samples = walk.samples().filter { it.faint || !it.lost }
        val since =
            samples.lastOrNull { (it.faint || it.state == State.FOLLOWING) && it.box.visible }?.time
                ?: return null
        if (start - since < Hiding.SAME_MOMENT) return null
        val kept = samples.filter { it.time >= since && it.time < start }
        return HideEarlier(since, path(kept, emptyList()).keys)
    }

    /** While lost, the last place stays covered, and just before it is found again both are. */
    private fun settled(samples: List<Sample>): List<Sample> {
        val result = samples.toMutableList()
        var index = 0
        while (index < samples.size) {
            if (!samples[index].lost) {
                index++
                continue
            }
            val start = index
            while (index < samples.size && samples[index].lost) index++
            val again = samples.getOrNull(index) ?: break
            val held = (samples.getOrNull(start - 1) ?: samples[start]).box
            val gone = abs(again.time - samples[start].time)
            if (gone < BLINK && near(held, again.box)) {
                for (i in start until index) result[i] =
                    Sample(samples[i].time, held.union(samples[i].box), State.CARRIED)
                continue
            }
            for (i in start until index) {
                if (gone < BLINK || abs(again.time - samples[i].time) <= LEAD) {
                    result[i] =
                        Sample(
                            samples[i].time,
                            held.union(again.box).union(samples[i].box),
                            if (gone < BLINK) State.CARRIED else samples[i].state,
                        )
                }
            }
        }
        return result
    }

    private fun path(samples: List<Sample>, placed: List<HideKey>): HidePath {
        val ordered = samples.sortedBy { it.time }.distinctBy { it.time }
        val keys = mutableListOf<HideKey>()
        val lost = mutableListOf<EditRange>()
        var since: Double? = null
        ordered.forEachIndexed { index, sample ->
            val before = ordered.getOrNull(index - 1)
            if (before != null && sample.time - before.time > HOLD)
                keys += before.key.copy(time = sample.time - HOLD_EDGE)
            keys += sample.key
            if (sample.lost && since == null) since = sample.time
            val from = since
            if (from != null && (!sample.lost || index == ordered.lastIndex)) {
                val last = lost.lastOrNull()
                if (last != null && from - last.end < MERGE)
                    lost[lost.lastIndex] = EditRange(last.start, sample.time)
                else lost += EditRange(from, sample.time)
                since = null
            }
        }
        return HidePath(simplified(keys, placed.map { it.time }), lost)
    }

    private fun simplified(keys: List<HideKey>, corners: List<Double>): List<HideKey> {
        if (keys.size < 3) return keys
        val keep = BooleanArray(keys.size)
        keep[0] = true
        keep[keys.lastIndex] = true
        for (corner in corners) {
            keys.indexOfFirst { it.time >= corner }.takeIf { it >= 0 }?.let { keep[it] = true }
        }
        val pending = ArrayDeque<IntRange>()
        var from = 0
        for (index in 1..keys.lastIndex) {
            if (keep[index]) {
                pending += from..index
                from = index
            }
        }
        while (pending.isNotEmpty()) {
            val range = pending.removeLast()
            val start = keys[range.first]
            val end = keys[range.last]
            var worst = 0.0
            var at = -1
            for (index in range.first + 1 until range.last) {
                val key = keys[index]
                val off = start.towards(end, key.time).distance(key)
                if (off > worst) {
                    worst = off
                    at = index
                }
            }
            if (at < 0 || worst <= TOLERANCE) continue
            keep[at] = true
            pending += range.first..at
            pending += at..range.last
        }
        return keys.filterIndexed { index, _ -> keep[index] }
    }

    private fun HideKey.distance(other: HideKey): Double =
        maxOf(
            abs(box.x - other.box.x),
            abs(box.right - other.box.right),
            TALL *
                maxOf(
                    abs(box.y - other.box.y),
                    abs(box.bottom - other.box.bottom),
                    abs(above - other.above),
                    abs(below - other.below),
                ),
        )

    private fun near(a: HideBox, b: HideBox): Boolean =
        maxOf(
            abs(a.x - b.x),
            abs(a.y - b.y),
            abs(a.right - b.right),
            abs(a.bottom - b.bottom),
        ) <= NEAR

    private const val LOOK_BACK = 20.0
    private const val BLINK = 0.5
    private const val LEAD = 0.25
    private const val MERGE = 0.5
    private const val NEAR = 0.008
    private const val HOLD = 0.1
    private const val HOLD_EDGE = 0.001
    private const val TOLERANCE = 0.001
    private const val TALL = 2.0
}
