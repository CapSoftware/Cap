package so.cap.kit

import kotlin.math.floor
import kotlin.math.max
import kotlin.math.min

/** The one time axis of the Studio timeline. The playhead stays at [centre], the film moves. */
class TimelineAxis(val time: Double, val scale: Double, val centre: Double) {
    fun position(of: Double): Double = centre + (of - time) * scale

    fun time(at: Double): Double = if (scale > 0) time + (at - centre) / scale else time

    fun scaled(to: Double, around: Double): TimelineAxis =
        if (to > 0) TimelineAxis(time(around) - (around - centre) / to, to, centre) else this
}

/** How far the timeline zooms: from the whole video on screen down to one frame per tile. */
class TimelineScale(duration: Double, width: Double, tile: Double) {
    val maximum: Double = tile * FRAMES_PER_SECOND

    val minimum: Double =
        if (duration > 0 && width > 0) min(width * WHOLE / duration, maximum) else maximum

    val initial: Double =
        if (duration > 0 && width > 0)
            clamp((width * OPENING / duration).coerceIn(tile * SLOWEST, tile * FASTEST))
        else maximum

    fun clamp(scale: Double): Double = scale.coerceIn(minimum, maximum)

    private companion object {
        const val FRAMES_PER_SECOND = 30.0
        const val WHOLE = 0.46
        const val OPENING = 2.2
        const val SLOWEST = 0.5
        const val FASTEST = 2.0
    }
}

/** Ruler labels that keep a readable distance at any scale, with quiet marks between them. */
class TimelineRuler(scale: Double, spacing: Double) {
    val step: Double
    val marks: Int

    init {
        val index = STEPS.indexOfFirst { it * scale >= spacing }.takeIf { it >= 0 }
        step = STEPS[index ?: STEPS.lastIndex]
        marks = MARKS[index ?: STEPS.lastIndex]
    }

    fun first(from: Double): Int = max(0, floor(from / step).toInt())

    private companion object {
        val STEPS =
            doubleArrayOf(0.1, 0.2, 0.5, 1.0, 2.0, 5.0, 10.0, 15.0, 30.0, 60.0, 120.0, 300.0, 600.0)
        val MARKS = intArrayOf(3, 2, 5, 4, 4, 5, 5, 3, 3, 4, 4, 5, 5)
    }
}

/** One clip placed on the finished video's time axis. */
class ClipSpan(val index: Int, val source: EditRange, val start: Double, val end: Double) {
    val duration: Double
        get() = end - start

    val rate: Double
        get() = source.speed

    fun sourceAt(output: Double): Double = source.start + (output - start) * rate

    fun outputAt(source: Double): Double = start + (source - this.source.start) / rate
}

val EditTimeline.spans: List<ClipSpan>
    get() {
        val starts = outputStarts
        return clips.mapIndexed { index, clip ->
            val end = starts.getOrNull(index + 1) ?: outputDuration
            ClipSpan(index, clip, starts[index], end)
        }
    }

/**
 * A trim in progress. The edge that is not dragged stays where it is on screen and the neighbours
 * ride along with the dragged one, so letting go moves nothing.
 */
class TrimDrag(
    private val timeline: EditTimeline,
    val clip: Int,
    val edge: TrimEdge,
    grabbed: Double,
) {
    private val span = timeline.spans[clip]
    private val offset = (if (edge == TrimEdge.START) span.start else span.end) - grabbed

    fun source(finger: Double): Double = span.sourceAt(finger + offset)

    fun finger(source: Double): Double = span.outputAt(source) - offset

    fun trimmed(source: Double): EditTimeline =
        if (edge == TrimEdge.START) timeline.trimmingStart(clip, source)
        else timeline.trimmingEnd(clip, source)

    /** How far the view has to move so the still edge keeps its place in [trimmed]. */
    fun shift(trimmed: EditTimeline): Double =
        if (edge == TrimEdge.START) trimmed.spans[clip].end - span.end else 0.0
}

/**
 * Carries the last reported playback time forward between reports, so film moves every frame. It
 * waits while the reports do, so a player that is still starting isn't run ahead of.
 */
class PlaybackClock(start: Double) {
    var time = start
        private set

    private var seen = start
    private var quiet = PATIENCE

    fun reset(to: Double) {
        time = to
        seen = to
        quiet = PATIENCE
    }

    fun advance(seconds: Double, reported: Double, limit: Double): Double {
        quiet = if (reported != seen) 0.0 else quiet + seconds
        seen = reported
        val next = if (quiet < PATIENCE) time + seconds.coerceIn(0.0, LONGEST_FRAME) else time
        val error = reported - next
        time = if (error > JUMP || error < -JUMP) reported else next + error * CORRECTION
        time = time.coerceIn(0.0, max(0.0, limit))
        return time
    }

    private companion object {
        const val LONGEST_FRAME = 0.1
        const val PATIENCE = 0.1
        const val JUMP = 0.2
        const val CORRECTION = 0.06
    }
}

/** Where a stretch of the recording plays in the finished video, joined up across plain splits. */
fun EditTimeline.played(start: Double, end: Double): List<EditRange> {
    val shown = mutableListOf<EditRange>()
    for (span in spans) {
        val from = maxOf(span.source.start, start)
        val to = minOf(span.source.end, end)
        if (to <= from) continue
        val at = span.outputAt(from)
        val last = shown.lastOrNull()
        if (last != null && at - last.end < JOIN)
            shown[shown.lastIndex] = EditRange(last.start, span.outputAt(to))
        else shown += EditRange(at, span.outputAt(to))
    }
    return shown
}

/**
 * Where a track that runs from [start] to [end] of the recording can be seen, when that is not all
 * of the finished video. The first and last [slack] seconds don't count: no two tracks start or
 * stop at quite the same moment.
 */
fun EditTimeline.playedInPart(start: Double, end: Double, slack: Double = 0.25): List<EditRange> {
    val generous = played(start - slack, end + slack).sumOf { it.end - it.start }
    return if (generous > outputDuration - slack) emptyList() else played(start, end)
}

private const val JOIN = 0.001
