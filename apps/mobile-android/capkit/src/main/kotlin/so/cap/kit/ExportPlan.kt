package so.cap.kit

import kotlin.math.roundToLong

private const val MICROS = 1_000_000.0

/**
 * When each sample of a video track is shown, in microseconds, which ones start a group, and how
 * many bytes each takes.
 */
class SampleTimes(
    val times: LongArray,
    private val sync: BooleanArray,
    sizes: IntArray = IntArray(times.size),
) {
    private val through = sizes.runningFold(0L) { sum, size -> sum + size }

    val size: Int
        get() = times.size

    fun bytes(from: Int, until: Int): Long = through[until] - through[from]

    /** The sample on screen at [timeUs]: the last one shown by then. */
    fun showing(timeUs: Long): Int {
        val found = times.binarySearch(timeUs)
        return (if (found >= 0) found else -found - 2).coerceAtLeast(0)
    }

    fun startsGroup(index: Int): Boolean = sync[index]

    /** The sample decoding has to start from to show [index]. */
    fun groupStart(index: Int): Int = (index downTo 0).firstOrNull { sync[it] } ?: 0

    fun nextGroup(from: Int): Int? = (from until size).firstOrNull { sync[it] }
}

/** The camera's own samples, and where they sit against the screen recording. */
class CameraTimes(
    private val samples: SampleTimes,
    private val offset: Double,
    private val duration: Double?,
) {
    /**
     * The camera sample for a moment of the screen recording, or null while there is no camera
     * picture. Cameras open a few hundredths of a second late, so the first picture is already
     * shown for the [HOLD] before it, unless its clip ends at [until] before the camera opens.
     */
    fun showing(source: Double, until: Double = Double.MAX_VALUE): Int? {
        val time = source - offset
        if (until <= offset) return null
        if (samples.size == 0 || time < -HOLD || (duration != null && time >= duration)) return null
        return samples.showing((time * MICROS).roundToLong() + TOLERANCE_US)
    }

    /**
     * The moments between [from] and [to], in the screen recording's seconds, with a new picture.
     */
    fun changes(from: Double, to: Double): List<Double> {
        val end = minOf(to, offset + (duration ?: Double.MAX_VALUE))
        return (samples.showing(((from - offset) * MICROS).roundToLong()) until samples.size)
            .asSequence()
            .map { samples.times[it] / MICROS + offset }
            .takeWhile { it < end }
            .filter { it > from }
            .toList()
    }

    companion object {
        const val HOLD = 0.1
        private const val TOLERANCE_US = 1_000L
    }
}

/** One picture of the edited video: when it is shown and which samples it is made from. */
data class ExportFrame(val outputUs: Long, val source: Double, val screen: Int, val camera: Int?)

/** A stretch of the edited video. */
sealed interface ExportPart

/** Pictures that differ from the recording, or that lead up to samples that can be copied. */
data class DrawnPictures(val frames: List<ExportFrame>) : ExportPart

/** Samples [first] until [end] of the recording, which can go into the edited video untouched. */
data class CopiedSamples(
    val first: Int,
    val end: Int,
    private val sourceUs: Long,
    private val outputUs: Double,
    private val speed: Double,
) : ExportPart {
    /** A sample already on screen when the clip starts is shown from the start of the clip. */
    fun outputUs(sourceTimeUs: Long): Long =
        (outputUs + (sourceTimeUs - sourceUs).coerceAtLeast(0) / speed).roundToLong()
}

/**
 * Decides which pictures an export draws and which samples it can copy. Times come from the
 * recording itself, so a still screen costs no more than the few samples it was recorded with.
 */
class ExportPlan(private val timeline: EditTimeline, private val screen: SampleTimes) {
    val durationUs: Long = (timeline.outputDuration * MICROS).roundToLong()

    private class Placed(val clip: EditRange, val outputUs: Double) {
        val startUs = (clip.start * MICROS).roundToLong()
        val endUs = (clip.end * MICROS).roundToLong()
        val outputEndUs = outputUs + clip.outputDuration * MICROS

        fun output(sourceUs: Long): Double = outputUs + (sourceUs - startUs) / clip.speed

        fun source(output: Double): Double = clip.start + (output - outputUs) / MICROS * clip.speed
    }

    private val placed =
        timeline.clips.zip(timeline.outputStarts) { clip, start -> Placed(clip, start * MICROS) }

    /**
     * The pictures to draw. Between two pictures of the recording there are more when something
     * else changes: a zoom on the move, the camera, or a caption at one of the [cues] (edited
     * seconds).
     */
    fun frames(
        camera: CameraTimes? = null,
        zooms: List<ZoomSegment> = emptyList(),
        cues: List<Double> = emptyList(),
    ): List<ExportFrame> {
        val sortedCues = cues.map { kotlin.math.ceil(it * MICROS) }.sorted()
        return placed.flatMap { frames(it, camera, zooms, sortedCues) }
    }

    private fun frames(
        clip: Placed,
        camera: CameraTimes?,
        zooms: List<ZoomSegment>,
        cues: List<Double>,
    ): List<ExportFrame> {
        val shown = recorded(clip)
        return shown.flatMapIndexed { index, (output, sample) ->
            val next = shown.getOrNull(index + 1)?.first ?: clip.outputEndUs
            between(output, next, clip, camera, zooms, cues).map { time ->
                val source = clip.source(time)
                ExportFrame(
                    time.roundToLong(),
                    source,
                    sample,
                    camera?.showing(source, clip.clip.end),
                )
            }
        }
    }

    /**
     * For an edit that leaves most pictures as they were recorded: the samples to copy, and the
     * pictures to draw between them. Copying starts at a group and goes on until a picture
     * [changes]. Samples too close together to be drawn are asked about too, so none is copied that
     * has to change.
     */
    fun parts(
        zooms: List<ZoomSegment> = emptyList(),
        changes: (ExportFrame) -> Boolean = { false },
    ): List<ExportPart> {
        val parts = mutableListOf<ExportPart>()
        for (clip in placed) {
            val first = screen.showing(clip.startUs + SNAP_US)
            val end = endSample(clip, first)
            val frames = frames(clip, null, zooms, emptyList()).groupBy { it.screen }
            val changed =
                BooleanArray(end - first) { index ->
                    val sample = first + index
                    val at = maxOf(clip.outputUs, clip.output(screen.times[sample]))
                    changes(ExportFrame(at.roundToLong(), clip.source(at), sample, null)) ||
                        frames[sample].orEmpty().any(changes)
                }
            fun canStart(sample: Int) = screen.startsGroup(sample) && !changed[sample - first]
            var sample = first
            while (sample < end) {
                val from = sample
                if (canStart(from)) {
                    while (sample < end && !changed[sample - first]) sample++
                    parts +=
                        CopiedSamples(from, sample, clip.startUs, clip.outputUs, clip.clip.speed)
                } else {
                    while (sample < end && !canStart(sample)) sample++
                    val drawn = (from until sample).flatMap { frames[it].orEmpty() }
                    val before = parts.lastOrNull()
                    if (before is DrawnPictures)
                        parts[parts.lastIndex] = DrawnPictures(before.frames + drawn)
                    else if (drawn.isNotEmpty()) parts += DrawnPictures(drawn)
                }
            }
        }
        return parts
    }

    /** Whether copied samples would play at a rate every phone and site can show. */
    fun copiesPlayWell(): Boolean = placed.all { clip ->
        val seconds = clip.clip.outputDuration
        val first = screen.showing(clip.startUs + SNAP_US)
        clip.clip.speed <= 1 || (endSample(clip, first) - first) / seconds <= MAX_COPIED_RATE
    }

    private fun endSample(clip: Placed, first: Int): Int {
        var end = screen.showing(clip.endUs) + 1
        while (end - 1 > first && screen.times[end - 1] >= clip.endUs - SNAP_US) end--
        return end
    }

    private fun recorded(clip: Placed): List<Pair<Double, Int>> {
        val first = screen.showing(clip.startUs + SNAP_US)
        val end = endSample(clip, first)
        val shown = mutableListOf(clip.outputUs to first)
        for (sample in first + 1 until end) {
            val following =
                if (sample + 1 < end) clip.output(screen.times[sample + 1]) else clip.outputEndUs
            if (clip.clip.speed > 1 && following - shown.last().first <= FRAME_US) continue
            shown += clip.output(screen.times[sample]) to sample
        }
        return shown
    }

    private fun between(
        from: Double,
        to: Double,
        clip: Placed,
        camera: CameraTimes?,
        zooms: List<ZoomSegment>,
        cues: List<Double>,
    ): List<Double> {
        val times = mutableListOf(from)
        if (to - from > LONG_GAP_US) {
            camera?.changes(clip.source(from), clip.source(to))?.forEach { source ->
                val time = clip.outputUs + (source - clip.clip.start) * MICROS / clip.clip.speed
                if (time - times.last() >= FRAME_US * 0.75 && to - time >= SOON_US) times += time
            }
            fillZooms(times, to, zooms)
        }
        for (cue in cues) {
            if (cue <= from || cue >= to) continue
            val after = times.indexOfFirst { it >= cue }
            val next = if (after < 0) to else times[after]
            if (next - cue <= SOON_US && next < clip.outputEndUs) continue
            if (next - cue < SNAP_US / 4) continue
            val at = if (after < 0) times.size else after
            times.add(at, maxOf(cue, times[at - 1] + SHORTEST_US))
        }
        return times
    }

    /** A zoom gets one more picture after it stops, so its motion blur does not stay on screen. */
    private fun fillZooms(times: MutableList<Double>, to: Double, zooms: List<ZoomSegment>) {
        val shown = times.toList()
        shown.forEachIndexed { index, start ->
            val end = shown.getOrElse(index + 1) { to }
            if (end - start <= LONG_GAP_US) return@forEachIndexed
            var last = StudioLayout.zoom(zooms, start / MICROS)
            var moved = false
            var time = start + FRAME_US
            while (end - time >= SOON_US) {
                val zoom = StudioLayout.zoom(zooms, time / MICROS)
                val moves = zoom != last
                if (moves || moved) times += time
                moved = moves
                last = zoom
                time += FRAME_US
            }
        }
        times.sort()
    }

    private companion object {
        const val FRAME_US = 1_000_000.0 / 30 + 1
        const val LONG_GAP_US = FRAME_US * 1.5
        const val SOON_US = 12_000.0
        const val SNAP_US = 4_000L

        /** The shortest a sample can be shown for in an MP4 with 90 000 ticks a second. */
        const val SHORTEST_US = 12.0
        const val MAX_COPIED_RATE = 62.0
    }
}

/** Whether the recorded picture is the whole edited one: no background, frame or camera shows. */
val StudioProject.fillsWithRecording: Boolean
    get() =
        aspectRatio == AspectRatio.AUTO &&
            background.padding <= 0 &&
            background.rounding <= 0 &&
            !background.device.frame &&
            !background.device.line &&
            !(background.device.cleanStatusBar && recording.insets.isNotEmpty()) &&
            !showsCamera

/** Whether every edited picture is a recorded one, apart from captions. */
val StudioProject.leavesPictureAlone: Boolean
    get() = fillsWithRecording && zoomSegments.isEmpty() && hidden.isEmpty()
