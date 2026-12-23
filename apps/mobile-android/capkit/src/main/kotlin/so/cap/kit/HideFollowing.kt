package so.cap.kit

import kotlin.math.abs
import kotlin.math.max
import kotlin.math.min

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
}

/**
 * [path] covers the area's own time. [earlier] is where the same thing was before it was hidden.
 */
data class HideFollowed(val path: HidePath, val earlier: HideEarlier? = null)

data class HideEarlier(val from: Double, val keys: List<HideKey>)

object HideFollowing {
    private class Sample(val time: Double, val box: HideBox, val state: HideTracker.State) {
        val lost: Boolean
            get() = state == HideTracker.State.LOST
    }

    suspend fun follow(
        area: HiddenArea,
        frames: HideFrames,
        report: (Float) -> Unit = {},
    ): HideFollowed {
        val placed = area.placedKeys
        val first = placed.first()
        val last = placed.last()
        val looksBack = first.time - area.start < Hiding.SAME_MOMENT
        val before = if (looksBack) min(LOOK_BACK, area.start) else 0.0
        val total = max(1e-6, area.end - min(area.start, first.time) + before)
        var done = 0.0
        suspend fun run(from: HideKey, to: Double, share: Boolean = true): List<Sample> {
            val length = abs(to - from.time)
            val samples =
                samples(from, to, frames) { reached ->
                    if (share) report(((done + abs(reached - from.time)) / total).toFloat())
                }
            if (share) done += length
            return samples
        }
        val found = mutableListOf<Sample>()
        if (first.time > area.start) found += run(first, area.start)
        for ((from, to) in placed.zipWithNext()) found += between(from, to) { a, b -> run(a, b) }
        if (last.time < area.end) found += run(last, area.end)
        val path = path(found, placed)
        val earlier =
            if (looksBack)
                earlier(first, area.start, frames) { reached ->
                    report(((done + area.start - reached) / total).toFloat().coerceAtMost(1f))
                }
            else null
        report(1f)
        return HideFollowed(path, earlier)
    }

    private suspend fun samples(
        from: HideKey,
        to: Double,
        frames: HideFrames,
        report: (Double) -> Unit,
    ): List<Sample> {
        val backwards = to < from.time
        var tracker: HideTracker? = null
        val samples = mutableListOf<Sample>()
        frames.read(min(from.time, to), max(from.time, to), backwards) { frame ->
            val following = tracker
            if (following == null) {
                tracker = HideTracker(frame, from.box)
                samples += Sample(frame.time, from.box, HideTracker.State.FOLLOWING)
            } else {
                val state = following.add(frame)
                samples += Sample(frame.time, following.box, state)
            }
            report(frame.time)
            true
        }
        return settled(samples)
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

    private suspend fun earlier(
        first: HideKey,
        start: Double,
        frames: HideFrames,
        report: (Double) -> Unit,
    ): HideEarlier? {
        val samples = mutableListOf<Sample>()
        var tracker: HideTracker? = null
        frames.read(max(0.0, start - LOOK_BACK), start, true) { frame ->
            report(frame.time)
            val following = tracker
            if (following == null) {
                tracker = HideTracker(frame, first.box)
                samples += Sample(frame.time, first.box, HideTracker.State.FOLLOWING)
                true
            } else {
                val state = following.add(frame)
                if (state != HideTracker.State.LOST)
                    samples += Sample(frame.time, following.box, state)
                state != HideTracker.State.LOST
            }
        }
        val since =
            samples.lastOrNull { it.state == HideTracker.State.FOLLOWING && it.box.visible }?.time
                ?: return null
        if (start - since < MIN_EARLIER) return null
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
            val held = samples[start].box
            val gone = abs(again.time - samples[start].time)
            if (gone < BLINK && near(held, again.box)) {
                for (i in start until index) result[i] =
                    Sample(samples[i].time, held, HideTracker.State.CARRIED)
                continue
            }
            for (i in start until index) {
                if (gone < BLINK || abs(again.time - samples[i].time) <= LEAD) {
                    result[i] =
                        Sample(
                            samples[i].time,
                            held.union(again.box),
                            if (gone < BLINK) HideTracker.State.CARRIED else samples[i].state,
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
                keys += HideKey(sample.time - HOLD_EDGE, before.box)
            keys += HideKey(sample.time, sample.box)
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
                val straight =
                    start.box.towards(end.box, (key.time - start.time) / (end.time - start.time))
                val off =
                    maxOf(
                        abs(straight.x - key.box.x),
                        abs(straight.y - key.box.y) * TALL,
                        abs(straight.right - key.box.right),
                        abs(straight.bottom - key.box.bottom) * TALL,
                    )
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

    private fun near(a: HideBox, b: HideBox): Boolean =
        maxOf(
            abs(a.x - b.x),
            abs(a.y - b.y),
            abs(a.right - b.right),
            abs(a.bottom - b.bottom),
        ) <= NEAR

    private const val LOOK_BACK = 20.0
    private const val MIN_EARLIER = 0.15
    private const val BLINK = 0.5
    private const val LEAD = 0.25
    private const val MERGE = 0.5
    private const val NEAR = 0.008
    private const val HOLD = 0.1
    private const val HOLD_EDGE = 0.001
    private const val TOLERANCE = 0.001
    private const val TALL = 2.0
}
