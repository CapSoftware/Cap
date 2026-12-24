package so.cap.mobile.features.studio

import android.media.MediaFormat
import java.io.File
import java.io.IOException
import kotlin.math.min
import kotlin.math.pow
import kotlin.math.roundToInt
import kotlin.math.roundToLong
import so.cap.kit.CameraTimes
import so.cap.kit.CaptionStyle
import so.cap.kit.CaptionTrack
import so.cap.kit.CopiedSamples
import so.cap.kit.DrawnPictures
import so.cap.kit.EditTimeline
import so.cap.kit.ExportFrame
import so.cap.kit.ExportNeeds
import so.cap.kit.ExportPart
import so.cap.kit.ExportPlan
import so.cap.kit.ExportSize
import so.cap.kit.ExportSource
import so.cap.kit.Hiding
import so.cap.kit.StudioLayout
import so.cap.kit.StudioProject
import so.cap.kit.StudioRect
import so.cap.kit.StudioSize
import so.cap.kit.fillsWithRecording
import so.cap.kit.leavesPictureAlone
import so.cap.media.VideoFormat

/** The least an export can do for an edit, decided before any of it is done. */
internal class ExportWork(
    val project: StudioProject,
    val quality: ExportQuality,
    captions: CaptionTrack?,
    val recording: File,
    cameraFile: File?,
) {
    val captions = captions?.takeIf { it.pages.isNotEmpty() }
    val screen by lazy { VideoTrack.of(recording) }
    val camera by lazy { cameraFile?.takeIf { project.showsCamera }?.let(VideoTrack::of) }
    private val plan by lazy { ExportPlan(project.timeline, screen.samples) }

    /** Whether nothing is drawn or cut, so the export is the recording. */
    val copiesAll: Boolean by lazy {
        val timeline = project.timeline
        project.leavesPictureAlone &&
            timeline.playsSame(EditTimeline(timeline.sourceDuration)) &&
            TrackReader.open(recording, VideoTrack.VIDEO)?.use { keeps(it.format) } == true
    }

    /** Samples to copy and pictures to draw between them, or null when all have to be drawn. */
    val parts: List<ExportPart>? by lazy {
        if (!keeps(screen.format) || !screen.inOrder || !plan.copiesPlayWell()) null
        else {
            val hidden = project.hidden.onWholeFrames(screen.samples)
            plan
                .parts(project.zoomSegments) { shot ->
                    val time = screen.samples.times[shot.screen] / 1_000_000.0
                    zooms(shot) || Hiding.covers(hidden, time, time).isNotEmpty()
                }
                .takeIf { parts ->
                    parts.any { it is CopiedSamples } &&
                        (screen.turned == 0 || parts.none { it is DrawnPictures })
                }
        }
    }

    /** Every picture of the edit, when all have to be drawn. */
    val shots: List<ExportFrame> by lazy {
        val times = camera?.let {
            CameraTimes(
                it.samples,
                project.recording.cameraOffset,
                project.recording.cameraDuration,
            )
        }
        plan.frames(times, project.zoomSegments, cues())
    }

    /** How [shots] are compressed. */
    val format: PictureFormat by lazy {
        val (width, height) =
            StudioLayout.exportSize(
                StudioLayout.baseSize(project),
                quality.longEdge,
                quality.shortEdge,
            )
        val perSecond = shots.size * 1_000_000.0 / plan.durationUs.coerceAtLeast(1)
        val rate = if (perSecond.roundToInt() > 45) 60 else 30
        PictureFormat(width, height, drawnBitrate(width, height, rate), rate)
    }

    val durationUs: Long
        get() = plan.durationUs

    /** Whether recorded pictures can go into the export as they are. */
    private fun keeps(format: MediaFormat): Boolean =
        captions == null &&
            project.fillsWithRecording &&
            min(
                format.getInteger(MediaFormat.KEY_WIDTH),
                format.getInteger(MediaFormat.KEY_HEIGHT),
            ) <= quality.shortEdge &&
            format.getString(MediaFormat.KEY_MIME) == MediaFormat.MIMETYPE_VIDEO_AVC

    /** What [shots] need when they are drawn as [format] says. */
    fun needs(shots: List<ExportFrame>, format: PictureFormat): ExportNeeds {
        val output = StudioSize(format.width.toDouble(), format.height.toDouble())
        val frame = StudioLayout.frame(project, output)
        val face = camera?.let { ExportSource(it.samples, share(checkNotNull(frame.camera), it)) }
        return ExportNeeds(
            shots,
            format.rate,
            ExportSource(screen.samples, share(frame.display, screen)),
            face,
            format.bitrate,
            ::zooms,
        )
    }

    /** Null when the recording can't be read. */
    fun size(): ExportSize? =
        try {
            measured()
        } catch (_: IOException) {
            null
        }

    private fun measured(): ExportSize {
        if (copiesAll) return ExportSize(recording.length(), exact = true)
        val parts = parts
        val pictures =
            if (parts == null) needs(shots, format).bytes
            else {
                val drawn = parts.filterIsInstance<DrawnPictures>().flatMap { it.frames }
                val copied =
                    parts.filterIsInstance<CopiedSamples>().sumOf {
                        screen.samples.bytes(it.first, it.end)
                    }
                copied + needs(drawn, recordedFormats(screen).first()).bytes
            }
        return ExportSize(pictures + soundBytes(), exact = false)
    }

    /** Clips at their own speed keep the recording's sound, and the others get new packets. */
    private fun soundBytes(): Long =
        TrackReader.open(recording, "audio/")?.use { reader ->
            var recorded = 0L
            while (!reader.ended) {
                recorded += reader.size
                reader.advance()
            }
            val (kept, changed) = project.timeline.clips.partition { it.speed == 1.0 }
            val bytes =
                recorded * kept.sumOf { it.duration } / project.timeline.sourceDuration +
                    SOUND_BITRATE / 8 * changed.sumOf { it.outputDuration }
            bytes.roundToLong()
        } ?: 0L

    private fun zooms(shot: ExportFrame) = ExportScene.zooms(project.zoomSegments, shot)

    /** When the words on screen change. */
    private fun cues(): List<Double> =
        captions
            ?.pages
            ?.flatMap { page ->
                val words =
                    if (project.captions.style == CaptionStyle.MINIMAL) emptyList()
                    else page.words.map { it.start }
                words + page.start + page.end
            }
            ?.distinct()
            .orEmpty()

    private companion object {
        /** What compressing a second time costs over what the recorder needed. */
        const val AGAIN = 1.2

        /** A picture half as large has half the pixels but more than half the detail. */
        const val DETAIL = 0.65

        fun share(at: StudioRect, track: VideoTrack): Double =
            AGAIN * (at.width * at.height / (track.width * track.height)).pow(DETAIL)
    }
}

/** The most an export that has to be drawn asks its encoder for. */
private fun drawnBitrate(width: Int, height: Int, rate: Int): Int =
    (width * height * rate * 0.14).toInt()

/** The recorder's own settings, now and before, at the frame rates it asks for, likelier first. */
internal fun recordedFormats(screen: VideoTrack): List<PictureFormat> {
    val seconds = (screen.samples.times.last() - screen.samples.times.first()) / 1_000_000.0
    val rates = if (screen.samples.size > 45 * seconds) listOf(60, 30) else listOf(30, 60)
    return rates.flatMap { rate ->
        PictureFormat.Recorder.entries.map { recorder ->
            PictureFormat(
                screen.width,
                screen.height,
                VideoFormat.studioBitrate(screen.width, screen.height, rate),
                rate,
                recorder,
            )
        }
    }
}
