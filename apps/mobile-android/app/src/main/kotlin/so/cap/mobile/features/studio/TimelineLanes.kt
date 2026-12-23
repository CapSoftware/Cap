package so.cap.mobile.features.studio

import androidx.compose.runtime.Composable
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.remember
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import java.util.Locale
import so.cap.kit.CaptionTrack
import so.cap.kit.EditRange
import so.cap.kit.Studio
import so.cap.kit.ZoomSegment
import so.cap.kit.spans
import so.cap.mobile.R

/** Something placed on the finished video's time axis, below the film. */
@Immutable
class TimelineBlock(
    val start: Double,
    val end: Double,
    val label: String?,
    val description: String,
    val look: Look = Look.SOLID,
) {
    enum class Look {
        SOLID,
        OUTLINE,
        QUIET,
        LINE,
    }
}

/** What a finger may do to the blocks of a lane. */
interface LaneEditing {
    val minimum: Double

    fun earliest(index: Int): Double

    fun latest(index: Int): Double

    /** Called for every move of the finger, with times in the finished video. */
    fun drag(index: Int, start: Double, end: Double)

    /** Called once when the finger lifts, to make the drag one step to undo. */
    fun finish()
}

/** One row under the film. A lane without blocks isn't shown. */
@Immutable
class TimelineLane(
    val name: String,
    val height: Dp,
    val blocks: List<TimelineBlock>,
    val editing: LaneEditing? = null,
    val selection: (Int) -> TimelineSelection,
) {
    val ranges: List<EditRange> = blocks.map { EditRange(it.start, it.end) }
}

/** The lanes this project has something to show in, most useful first. */
@Composable
internal fun timelineLanes(
    model: StudioEditorModel,
    captions: CaptionTrack?,
): List<TimelineLane> {
    val project = model.project
    val timeline = model.timeline
    val zoomName = stringResource(R.string.timeline_zooms)
    val zoomLabel = stringResource(R.string.timeline_zoom_label)
    val suggestedLabel = stringResource(R.string.timeline_suggested_zoom_label)
    val zooms =
        remember(model, project.zoomSegments, zoomName, zoomLabel, suggestedLabel) {
            TimelineLane(
                zoomName,
                26.dp,
                project.zoomSegments.map { zoom ->
                    val amount = times(zoom.amount)
                    TimelineBlock(
                        zoom.start,
                        zoom.end,
                        amount,
                        String.format(if (zoom.suggested) suggestedLabel else zoomLabel, amount),
                        if (zoom.suggested) TimelineBlock.Look.OUTLINE
                        else TimelineBlock.Look.SOLID,
                    )
                },
                ZoomEditing(model),
                TimelineSelection::Zoom,
            )
        }
    val captionsName = stringResource(R.string.studio_tool_captions)
    val captionLane =
        remember(captions, project.captions.enabled, captionsName) {
            captions
                ?.takeIf { project.captions.enabled }
                ?.let { track ->
                    TimelineLane(
                        captionsName,
                        20.dp,
                        track.pages.map { page ->
                            val text =
                                page.lines.joinToString(" ") { line ->
                                    line.joinToString(" ") { it.text }
                                }
                            TimelineBlock(
                                page.start,
                                page.end,
                                text,
                                text,
                                TimelineBlock.Look.QUIET,
                            )
                        },
                        selection = TimelineSelection::Caption,
                    )
                }
        }
    val cameraName = stringResource(R.string.studio_tool_camera)
    val cameraLane =
        remember(timeline.clips, project.recording, project.showsCamera, cameraName) {
            if (!project.showsCamera) null
            else
                TimelineLane(
                    cameraName,
                    12.dp,
                    cameraBlocks(
                        project.recording.cameraOffset,
                        project.recording.cameraDuration,
                        timeline,
                        cameraName,
                    ),
                    selection = { TimelineSelection.Camera },
                )
        }
    return remember(zooms, captionLane, cameraLane) {
        listOfNotNull(zooms, captionLane, cameraLane).filter { it.blocks.isNotEmpty() }
    }
}

internal fun times(amount: Double): String =
    if (amount % 1.0 < 0.05) String.format(Locale.ROOT, "%.0f×", amount)
    else String.format(Locale.ROOT, "%.1f×", amount)

private fun cameraBlocks(
    offset: Double,
    duration: Double?,
    timeline: so.cap.kit.EditTimeline,
    name: String,
): List<TimelineBlock> {
    val end = duration?.let { offset + it } ?: Double.MAX_VALUE
    val shown = mutableListOf<EditRange>()
    for (span in timeline.spans) {
        val from = maxOf(span.source.start, offset - CAMERA_SLACK)
        val to = minOf(span.source.end, end + CAMERA_SLACK)
        if (to <= from) continue
        val start = span.outputAt(from)
        val last = shown.lastOrNull()
        if (last != null && start - last.end < CAMERA_SLACK)
            shown[shown.lastIndex] = EditRange(last.start, span.outputAt(to))
        else shown += EditRange(start, span.outputAt(to))
    }
    return shown.map { TimelineBlock(it.start, it.end, null, name, TimelineBlock.Look.LINE) }
}

private const val CAMERA_SLACK = 0.25

private class ZoomEditing(private val model: StudioEditorModel) : LaneEditing {
    override val minimum = Studio.MIN_ZOOM

    private val zooms: List<ZoomSegment>
        get() = model.project.zoomSegments

    override fun earliest(index: Int): Double = zooms.getOrNull(index - 1)?.end ?: 0.0

    override fun latest(index: Int): Double =
        zooms.getOrNull(index + 1)?.start ?: model.timeline.outputDuration

    override fun drag(index: Int, start: Double, end: Double) = model.dragZoom(index, start, end)

    override fun finish() = model.finishAdjusting()
}
