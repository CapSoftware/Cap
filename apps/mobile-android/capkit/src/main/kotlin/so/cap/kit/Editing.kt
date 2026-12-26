@file:UseSerializers(StrictBooleanSerializer::class, NumberSerializer::class)

package so.cap.kit

import kotlin.math.abs
import kotlinx.serialization.EncodeDefault
import kotlinx.serialization.ExperimentalSerializationApi
import kotlinx.serialization.Serializable
import kotlinx.serialization.UseSerializers

// minOf and maxOf answer NaN when either side is NaN and order the two zeros. Swift's min and max,
// which the iOS editor is written with, answer the first argument unless the second compares
// below it (min) or at least it (max), so a NaN from a caller is absorbed at the same places.
internal fun smaller(x: Double, y: Double): Double = if (y < x) y else x

internal fun larger(x: Double, y: Double): Double = if (y >= x) y else x

private fun sameNumber(a: Double, b: Double): Boolean = a == b || (a.isNaN() && b.isNaN())

private fun numberHash(value: Double): Int = (value + 0.0).hashCode()

/**
 * A stretch of the source, in source seconds. As a clip it also has a [speed], so it fills
 * [outputDuration] seconds of the edited video. The speed is left out of the JSON when it is 1,
 * which keeps older projects and the web editor's keep ranges unchanged.
 */
@OptIn(ExperimentalSerializationApi::class)
@Serializable
data class EditRange(
    val start: Double,
    val end: Double,
    @EncodeDefault(EncodeDefault.Mode.NEVER) val speed: Double = 1.0,
) {
    val duration: Double
        get() = end - start

    val outputDuration: Double
        get() = duration / speed

    // A data class compares doubles by their bits, so 0.0 and -0.0 would differ. Swift's == has
    // them equal, and isUnchanged depends on it when a trim lands on -0.0.
    override fun equals(other: Any?): Boolean =
        other is EditRange &&
            sameNumber(start, other.start) &&
            sameNumber(end, other.end) &&
            sameNumber(speed, other.speed)

    override fun hashCode(): Int =
        31 * (31 * numberHash(start) + numberHash(end)) + numberHash(speed)
}

@Serializable
data class CapEditState(val status: Status, val duration: Double, val hasEdits: Boolean) {
    @Serializable(with = Status.Serializer::class)
    enum class Status(override val rawValue: String) : RawValue {
        AVAILABLE("available"),
        PRO_REQUIRED("pro_required"),
        NOT_EDITABLE("not_editable"),
        BUSY("busy");

        internal object Serializer :
            RawValueSerializer<Status>("CapEditState.Status", entries, NOT_EDITABLE)
    }
}

class EditTimeline private constructor(val sourceDuration: Double, val clips: List<EditRange>) {
    /** A clip and how far into it, in source seconds whatever the clip's speed. */
    data class Location(val index: Int, val offset: Double)

    val outputDuration: Double
        get() = clips.sumOf { it.outputDuration }

    val changesSpeed: Boolean
        get() = clips.any { it.speed != 1.0 }

    val isUnchanged: Boolean
        get() = clips == listOf(EditRange(0.0, sourceDuration))

    val keepRanges: List<EditRange>
        get() = clips

    fun playsSame(other: EditTimeline): Boolean = joined(clips) == joined(other.clips)

    val outputStarts: List<Double>
        get() {
            var total = 0.0
            return clips.map { clip -> total.also { total += clip.outputDuration } }
        }

    fun locate(output: Double): Location? {
        var remaining = smaller(larger(0.0, output), outputDuration)
        clips.forEachIndexed { index, clip ->
            if (remaining < clip.outputDuration || index == clips.lastIndex) {
                return Location(index, smaller(remaining * clip.speed, clip.duration))
            }
            remaining -= clip.outputDuration
        }
        return null
    }

    fun sourceTime(forOutput: Double): Double {
        val (index, offset) = locate(forOutput) ?: return 0.0
        return clips[index].start + offset
    }

    fun outputTime(forSource: Double): Double {
        var total = 0.0
        var following = -1
        var followingStart = 0.0
        clips.forEachIndexed { index, clip ->
            if (forSource >= clip.start && forSource <= clip.end) {
                return total + forSource / clip.speed - clip.start / clip.speed
            }
            if (forSource < clip.start && (following < 0 || clip.start < clips[following].start)) {
                following = index
                followingStart = total
            }
            total += clip.outputDuration
        }
        return if (following < 0) total else followingStart
    }

    fun speed(atOutput: Double): Double = locate(atOutput)?.let { clips[it.index].speed } ?: 1.0

    fun settingSpeed(clipAt: Int, speed: Double): EditTimeline {
        val clip = clips.getOrNull(clipAt) ?: return this
        return replacing(clipAt, clip.copy(speed = clampSpeed(speed)))
    }

    fun settingSpeed(speed: Double): EditTimeline =
        EditTimeline(sourceDuration, clips.map { it.copy(speed = clampSpeed(speed)) })

    /**
     * Plays [ranges], given in source seconds, at [speed] and leaves everything else as it is.
     * Clips are split where a range begins or ends inside them. An edge too close to a clip's own
     * edge to leave a playable piece moves out to it, and a clip already playing faster keeps its
     * speed.
     */
    fun speedingUp(ranges: List<EditRange>, speed: Double): EditTimeline {
        val fast = clampSpeed(speed)
        val sorted = merged(ranges)
        val pieces = clips.flatMap { clip ->
            if (clip.speed >= fast) return@flatMap listOf(clip)
            val result = mutableListOf<EditRange>()
            var cursor = clip.start
            for (range in sorted) {
                val start =
                    larger(range.start, cursor).let {
                        if (it - cursor < MINIMUM_CLIP) cursor else it
                    }
                val end =
                    smaller(range.end, clip.end).let {
                        if (clip.end - it < MINIMUM_CLIP) clip.end else it
                    }
                if (range.end <= cursor || range.start >= clip.end || end - start < MINIMUM_CLIP)
                    continue
                if (start > cursor) result += clip.copy(start = cursor, end = start)
                result += EditRange(start, end, fast)
                cursor = end
            }
            if (cursor < clip.end) result += clip.copy(start = cursor)
            result
        }
        return EditTimeline(sourceDuration, pieces)
    }

    fun clipIndex(containingSource: Double): Int? =
        clips
            .indexOfFirst { containingSource >= it.start && containingSource <= it.end }
            .takeIf { it >= 0 }

    val removedRanges: List<EditRange>
        get() {
            val removed = mutableListOf<EditRange>()
            var cursor = 0.0
            for (clip in clips.sortedBy { it.start }) {
                if (clip.start - cursor > 1e-6) removed += EditRange(cursor, clip.start)
                cursor = clip.end
            }
            if (sourceDuration - cursor > 1e-6) removed += EditRange(cursor, sourceDuration)
            return removed
        }

    fun splitting(atOutput: Double): EditTimeline? {
        val (index, offset) = locate(atOutput) ?: return null
        val clip = clips[index]
        if (!(offset >= MINIMUM_CLIP && clip.duration - offset >= MINIMUM_CLIP)) return null
        val cut = clip.start + offset
        val pieces = listOf(clip.copy(end = cut), clip.copy(start = cut))
        return EditTimeline(sourceDuration, clips.take(index) + pieces + clips.drop(index + 1))
    }

    fun deleting(clipAt: Int): EditTimeline? {
        if (clipAt !in clips.indices || clips.size <= 1) return null
        return EditTimeline(sourceDuration, clips.filterIndexed { index, _ -> index != clipAt })
    }

    fun moving(clipAt: Int, to: Int): EditTimeline? {
        if (clipAt !in clips.indices || to !in clips.indices || clipAt == to) return null
        val order = clips.toMutableList()
        order.add(to, order.removeAt(clipAt))
        return EditTimeline(sourceDuration, order)
    }

    fun trimmingStart(clipAt: Int, start: Double): EditTimeline {
        val clip = clips.getOrNull(clipAt) ?: return this
        val trimmed = smaller(larger(earliestStart(clipAt), start), clip.end - MINIMUM_CLIP)
        return replacing(clipAt, clip.copy(start = trimmed))
    }

    fun trimmingEnd(clipAt: Int, end: Double): EditTimeline {
        val clip = clips.getOrNull(clipAt) ?: return this
        val trimmed = larger(smaller(latestEnd(clipAt), end), clip.start + MINIMUM_CLIP)
        return replacing(clipAt, clip.copy(end = trimmed))
    }

    fun earliestStart(ofClipAt: Int): Double {
        val start = clips[ofClipAt].start
        return clips.filter { it.start < start }.maxOfOrNull { it.end } ?: 0.0
    }

    fun latestEnd(ofClipAt: Int): Double {
        val start = clips[ofClipAt].start
        return clips.filter { it.start > start }.minOfOrNull { it.start } ?: sourceDuration
    }

    private fun replacing(index: Int, clip: EditRange): EditTimeline =
        EditTimeline(sourceDuration, clips.take(index) + clip + clips.drop(index + 1))

    override fun equals(other: Any?): Boolean =
        other is EditTimeline &&
            sameNumber(sourceDuration, other.sourceDuration) &&
            clips == other.clips

    override fun hashCode(): Int = 31 * numberHash(sourceDuration) + clips.hashCode()

    companion object {
        const val MINIMUM_CLIP = 0.1
        const val MINIMUM_SPEED = 0.5
        const val MAXIMUM_SPEED = 4.0

        fun clampSpeed(speed: Double): Double =
            if (speed.isFinite()) speed.coerceIn(MINIMUM_SPEED, MAXIMUM_SPEED) else 1.0

        operator fun invoke(sourceDuration: Double): EditTimeline {
            val duration = larger(0.0, sourceDuration)
            val whole = if (duration > 0) listOf(EditRange(0.0, duration)) else emptyList()
            return EditTimeline(duration, whole)
        }

        operator fun invoke(sourceDuration: Double, clips: List<EditRange>): EditTimeline {
            val duration = larger(0.0, sourceDuration)
            return EditTimeline(duration, normalize(clips, duration))
        }

        fun arranged(sourceDuration: Double, clips: List<EditRange>): EditTimeline {
            val duration = larger(0.0, sourceDuration)
            val sorted = normalize(clips, duration)
            val kept = clamped(clips, duration)
            return EditTimeline(duration, if (kept.size == sorted.size) kept else sorted)
        }

        private fun joined(ranges: List<EditRange>): List<EditRange> {
            val result = mutableListOf<EditRange>()
            for (range in ranges) {
                val last = result.lastOrNull()
                if (
                    last != null && abs(range.start - last.end) < 1e-9 && range.speed == last.speed
                ) {
                    result[result.lastIndex] = last.copy(end = range.end)
                } else {
                    result += range
                }
            }
            return result
        }

        private fun clamped(ranges: List<EditRange>, duration: Double): List<EditRange> =
            ranges
                .map {
                    EditRange(
                        smaller(larger(0.0, it.start), duration),
                        smaller(larger(0.0, it.end), duration),
                        clampSpeed(it.speed),
                    )
                }
                .filter { it.duration >= MINIMUM_CLIP }

        private fun merged(ranges: List<EditRange>): List<EditRange> {
            val result = mutableListOf<EditRange>()
            for (range in ranges.sortedBy { it.start }) {
                val last = result.lastOrNull()
                if (last != null && range.start <= last.end) {
                    result[result.lastIndex] = last.copy(end = larger(last.end, range.end))
                } else {
                    result += range
                }
            }
            return result
        }

        private fun normalize(ranges: List<EditRange>, duration: Double): List<EditRange> {
            val sorted =
                clamped(ranges, duration).sortedWith { a, b ->
                    if (a.start < b.start) -1 else if (b.start < a.start) 1 else 0
                }
            val result = mutableListOf<EditRange>()
            for (range in sorted) {
                val last = result.lastOrNull()
                if (last != null && range.start < last.end) {
                    if (range.speed == last.speed) {
                        result[result.lastIndex] = last.copy(end = larger(last.end, range.end))
                    } else if (range.end - last.end >= MINIMUM_CLIP) {
                        result += range.copy(start = last.end)
                    }
                } else {
                    result += range
                }
            }
            return result
        }
    }
}

class EditHistory
private constructor(
    val timeline: EditTimeline,
    private val undoStack: List<EditTimeline>,
    private val redoStack: List<EditTimeline>,
) {
    constructor(timeline: EditTimeline) : this(timeline, emptyList(), emptyList())

    val canUndo: Boolean
        get() = undoStack.isNotEmpty()

    val canRedo: Boolean
        get() = redoStack.isNotEmpty()

    fun applying(next: EditTimeline): EditHistory =
        EditHistory(next, undoStack + timeline, emptyList())

    /** The same steps on a video that turned out to have another length. */
    fun fitting(length: Double): EditHistory =
        EditHistory(
            timeline.fitting(length),
            undoStack.map { it.fitting(length) },
            redoStack.map { it.fitting(length) },
        )

    fun undone(): EditHistory? {
        val previous = undoStack.lastOrNull() ?: return null
        return EditHistory(previous, undoStack.dropLast(1), redoStack + timeline)
    }

    fun redone(): EditHistory? {
        val next = redoStack.lastOrNull() ?: return null
        return EditHistory(next, undoStack + timeline, redoStack.dropLast(1))
    }
}
