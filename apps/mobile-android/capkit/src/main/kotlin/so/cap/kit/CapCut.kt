package so.cap.kit

import kotlin.math.abs

/** Everything from [output] on is kept. */
fun EditTimeline.startingAt(output: Double): EditTimeline? {
    val (index, offset) = locate(output) ?: return null
    if (index == 0 && offset < EditTimeline.MINIMUM_CLIP) return null
    val clip = clips[index]
    return keeping(listOf(clip.copy(start = clip.start + offset)) + clips.drop(index + 1))
}

/** Everything up to [output] is kept. */
fun EditTimeline.endingAt(output: Double): EditTimeline? {
    val (index, offset) = locate(output) ?: return null
    val clip = clips[index]
    if (index == clips.lastIndex && clip.duration - offset < EditTimeline.MINIMUM_CLIP) return null
    return keeping(clips.take(index) + clip.copy(end = clip.start + offset))
}

private fun EditTimeline.keeping(ranges: List<EditRange>): EditTimeline? {
    val whole = ranges.filter { it.duration >= EditTimeline.MINIMUM_CLIP }
    if (whole.isEmpty()) return null
    return EditTimeline(sourceDuration, whole).takeIf { it != this }
}

/** A removed stretch comes back and joins the parts on either side of it. */
fun EditTimeline.bringingBack(removed: EditRange): EditTimeline {
    fun meets(a: Double, b: Double) = abs(a - b) < SEAM
    val before = clips.lastOrNull { meets(it.end, removed.start) }
    val after = clips.firstOrNull { meets(it.start, removed.end) }
    val joined = EditRange(before?.start ?: removed.start, after?.end ?: removed.end)
    return EditTimeline(sourceDuration, clips.filter { it != before && it != after } + joined)
}

/**
 * The same cuts on a video that is really [length] long. What ran to the end still does, and what
 * lies past the end is gone.
 */
fun EditTimeline.fitting(length: Double): EditTimeline {
    val ranges = clips.map { if (it.end >= sourceDuration - SEAM) it.copy(end = length) else it }
    return EditTimeline(length, ranges).takeIf { it.clips.isNotEmpty() } ?: EditTimeline(length)
}

/** False for splits alone, which play exactly like the video that is already there. */
val EditTimeline.changesVideo: Boolean
    get() = !playsSame(EditTimeline(sourceDuration))

/** One place where the finished video jumps over something that was removed. */
data class CutSeam(val output: Double, val removed: EditRange)

val EditTimeline.seams: List<CutSeam>
    get() = removedRanges.map { CutSeam(outputTime(it.start), it) }

/**
 * How many of [moments] sit on something that was removed. The server moves the time of every
 * comment and reaction on a kept part and clears it on a removed one.
 */
fun EditTimeline.losing(moments: List<Double>): Int = moments.count { moment ->
    removedRanges.any { moment > it.start + SERVER_SLACK && moment < it.end - SERVER_SLACK }
}

/**
 * Whether a finished render is the one that was asked for. A failed render leaves the video as it
 * was and is reported nowhere else, so the lengths decide.
 */
fun rendered(wanted: Double, before: Double, now: Double): Boolean =
    abs(now - wanted) < abs(now - before)

private const val SEAM = 1e-6
private const val SERVER_SLACK = 0.001
