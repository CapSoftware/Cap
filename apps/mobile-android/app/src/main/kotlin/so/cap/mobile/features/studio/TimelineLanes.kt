package so.cap.mobile.features.studio

import androidx.compose.runtime.Composable
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.remember
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import java.util.Locale
import so.cap.kit.BlockDrag
import so.cap.kit.CapFormat
import so.cap.kit.CaptionTrack
import so.cap.kit.EditRange
import so.cap.kit.HiddenArea
import so.cap.kit.HideStyle
import so.cap.kit.Studio
import so.cap.kit.ZoomSegment
import so.cap.kit.played
import so.cap.kit.playedInPart
import so.cap.kit.trimmingHidden
import so.cap.mobile.R

/** Something placed on the finished video's time axis, below the film. */
@Immutable
class TimelineBlock(
    val start: Double,
    val end: Double,
    val label: String?,
    val description: String,
    val look: Look = Look.SOLID,
    /** What a finger can take hold of, in a lane that can be edited. */
    val parts: Set<BlockDrag.Part> = BlockDrag.Part.entries.toSet(),
    /** Stretches of it that need another look. */
    val doubts: List<EditRange> = emptyList(),
    /** Read while drawing. The part that is ready while work on it goes on, or null at rest. */
    val ready: () -> List<EditRange>? = { null },
    /** What a tap does instead of picking the block. */
    val onTap: (() -> Unit)? = null,
    /** For when [label] doesn't fit. */
    val short: String? = null,
) {
    enum class Look {
        SOLID,
        OUTLINE,
        QUIET,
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
    /** Whether it still says something as a thin line. */
    val slims: Boolean = true,
    val selection: (Int) -> TimelineSelection,
) {
    val ranges: List<EditRange> = blocks.map { EditRange(it.start, it.end) }
}

/**
 * The lanes this project has something to show in, most useful first. A camera that is there from
 * start to finish has nothing to say, so it only gets a lane when it comes or goes.
 */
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
    val zoomWords = stringResource(R.string.timeline_zoom_words)
    val zooms =
        remember(model, project.zoomSegments, zoomName, zoomLabel, suggestedLabel, zoomWords) {
            TimelineLane(
                zoomName,
                26.dp,
                project.zoomSegments.map { zoom ->
                    val amount = times(zoom.amount)
                    TimelineBlock(
                        zoom.start,
                        zoom.end,
                        String.format(zoomWords, amount),
                        String.format(if (zoom.suggested) suggestedLabel else zoomLabel, amount),
                        if (zoom.suggested) TimelineBlock.Look.OUTLINE
                        else TimelineBlock.Look.SOLID,
                        short = amount,
                    )
                },
                ZoomEditing(model),
                selection = TimelineSelection::Zoom,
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
                    20.dp,
                    timeline
                        .playedInPart(
                            project.recording.cameraOffset,
                            project.recording.cameraDuration?.let {
                                project.recording.cameraOffset + it
                            } ?: Double.MAX_VALUE,
                        )
                        .map {
                            TimelineBlock(
                                it.start,
                                it.end,
                                cameraName,
                                cameraName,
                                TimelineBlock.Look.QUIET,
                            )
                        },
                    slims = false,
                    selection = { TimelineSelection.Camera },
                )
        }
    val hiddenLane = hiddenLane(model)
    return remember(zooms, hiddenLane, captionLane, cameraLane) {
        listOfNotNull(zooms, hiddenLane, captionLane, cameraLane).filter { it.blocks.isNotEmpty() }
    }
}

@Composable
private fun hiddenLane(model: StudioEditorModel): TimelineLane {
    val areas = model.project.hidden
    val timeline = model.timeline
    val name = stringResource(R.string.timeline_hidden)
    val label = stringResource(R.string.timeline_hidden_label)
    val alsoHere = stringResource(R.string.hide_also_here)
    val alsoLabel = stringResource(R.string.hide_earlier)
    val styles = HideStyle.entries.associateWith { hideStyleLabel(it) }
    val earlier = model.hideHints.earlier.toMap()
    return remember(model, areas, timeline.clips, earlier, name, label) {
        val pieces = areas.flatMapIndexed { index, area ->
            timeline.played(area.start, area.end).let { all ->
                all.mapIndexed { at, range ->
                    HiddenPiece(index, area, range, at == 0, at == all.lastIndex)
                }
            }
        }
        val offers = areas.flatMapIndexed { index, area ->
            val from = earlier[area.id]?.from?.takeIf { it < area.start }
            if (from == null) emptyList()
            else
                timeline.played(from, area.start).map { HiddenPiece(index, area, it, false, false) }
        }
        val blocks = pieces.map { piece ->
            val style = styles.getValue(piece.area.style)
            TimelineBlock(
                piece.range.start,
                piece.range.end,
                style,
                String.format(label, style),
                parts =
                    buildSet {
                        if (piece.first) add(BlockDrag.Part.START)
                        if (piece.last) add(BlockDrag.Part.END)
                    },
                doubts =
                    piece.area.lost
                        .flatMap { timeline.played(it.start, it.end) }
                        .filter { it.start < piece.range.end && it.end > piece.range.start },
                ready = {
                    model.hideHints.following
                        ?.takeIf { it.area == piece.area.id }
                        ?.let { timeline.played(it.range.start, it.range.end) }
                },
            )
        }
        val offered = offers.map { offer ->
            TimelineBlock(
                offer.range.start,
                offer.range.end,
                alsoHere,
                String.format(alsoLabel, CapFormat.timestamp(offers.first().range.start)),
                TimelineBlock.Look.OUTLINE,
                parts = emptySet(),
                onTap = { model.hideEarlier(offer.area.id) },
            )
        }
        TimelineLane(name, 22.dp, blocks + offered, HiddenEditing(model, pieces)) {
            TimelineSelection.Hidden((pieces + offers)[it].index)
        }
    }
}

private class HiddenPiece(
    val index: Int,
    val area: HiddenArea,
    val range: EditRange,
    val first: Boolean,
    val last: Boolean,
)

internal fun times(amount: Double): String =
    if (amount % 1.0 < 0.05) String.format(Locale.ROOT, "%.0f×", amount)
    else String.format(Locale.ROOT, "%.1f×", amount)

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

/** Only the two ends move: what is covered in between belongs to the recording. */
private class HiddenEditing(
    private val model: StudioEditorModel,
    private val pieces: List<HiddenPiece>,
) : LaneEditing {
    override val minimum = Studio.MIN_ZOOM

    override fun earliest(index: Int): Double = 0.0

    override fun latest(index: Int): Double = model.timeline.outputDuration

    override fun drag(index: Int, start: Double, end: Double) {
        val piece = pieces[index]
        val area = piece.area
        val timeline = model.timeline
        val from = if (start == piece.range.start) area.start else timeline.sourceTime(start)
        val to = if (end == piece.range.end) area.end else timeline.sourceTime(end)
        if (from < to) model.adjust(model.project.trimmingHidden(area.id, from, to))
    }

    override fun finish() = model.finishAdjusting()
}
