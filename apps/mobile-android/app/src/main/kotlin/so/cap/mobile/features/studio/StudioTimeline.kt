package so.cap.mobile.features.studio

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxScope
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.input.pointer.PointerInputScope
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.ProgressBarRangeInfo
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.onClick
import androidx.compose.ui.semantics.progressBarRangeInfo
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.setProgress
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.unit.dp
import kotlin.math.abs
import so.cap.kit.CapFormat
import so.cap.kit.EditRange
import so.cap.kit.EditTimeline
import so.cap.kit.TrimEdge
import so.cap.kit.TrimTrack
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapColorTokens
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.monospacedDigit
import so.cap.mobile.features.edit.FilmStrip
import so.cap.mobile.features.edit.Filmstrip
import so.cap.mobile.features.edit.seconds

private val ClipFill = Color(0xFF222222)
private val ClipStripe = Color.White.copy(alpha = 0.06f)
private val CutShade = Color.Black.copy(alpha = 0.62f)
private val FilmShade = Color.Black.copy(alpha = 0.28f)
private val ClipGap = Color(0xFF111111)
private val LabelPill = Color(0xFF111111).copy(alpha = 0.78f)
private const val MIN_TILE_ASPECT = 0.8f
private const val EDGE_REACH = 22.0
private const val ACCESSIBILITY_STEP = 0.5

private sealed interface StudioDrag {
    data object Scrub : StudioDrag

    data class Trim(val clip: Int, val edge: TrimEdge) : StudioDrag
}

@Composable
fun StudioTimeline(
    model: StudioEditorModel,
    filmstrip: Filmstrip?,
    aspect: Float,
    big: Boolean,
    modifier: Modifier = Modifier,
) {
    BoxWithConstraints(modifier) {
        val width = maxWidth.value
        val shown = model.displayedTimeline
        val track = TrimTrack(shown.sourceDuration, width.toDouble())
        val timelineLabel = stringResource(R.string.editor_timeline)
        Box(
            Modifier.fillMaxSize()
                .testTag("studio-timeline")
                .semantics {
                    contentDescription = timelineLabel
                    stateDescription = seconds(model.outputTime)
                    progressBarRangeInfo =
                        ProgressBarRangeInfo(
                            model.outputTime.toFloat(),
                            0f..model.timeline.outputDuration.toFloat(),
                        )
                    setProgress { target ->
                        model.seek(target.toDouble())
                        true
                    }
                }
                .pointerInput(model, width) { studioGestures(model, track) }
        ) {
            Box(
                Modifier.fillMaxSize().clip(RoundedCornerShape(CapThemeRadius)).background(ClipFill)
            ) {
                if (filmstrip == null) {
                    Stripes()
                } else {
                    FilmStrip(
                        filmstrip = filmstrip,
                        track = track,
                        aspect = aspect.coerceAtLeast(MIN_TILE_ASPECT),
                        inset = 0.dp,
                        modifier = Modifier.fillMaxSize(),
                    )
                    Box(Modifier.fillMaxSize().background(FilmShade))
                }
                RemovedRanges(shown, track)
                ClipGaps(shown, track)
            }
            ZoomMarkers(model, track)
            shown.clips.forEachIndexed { index, clip ->
                ClipFrame(model, shown, track, index, clip, big && shown.clips.size > 1)
            }
            Playhead(model, shown, track)
        }
    }
}

private val CapThemeRadius = 12.dp

@Composable
private fun Stripes() {
    Canvas(Modifier.fillMaxSize()) {
        var x = 0f
        val spacing = 26.dp.toPx()
        val width = 1.dp.toPx()
        while (x < size.width) {
            drawRect(ClipStripe, Offset(x, 0f), Size(width, size.height))
            x += spacing
        }
    }
}

@Composable
private fun RemovedRanges(timeline: EditTimeline, track: TrimTrack) {
    Canvas(Modifier.fillMaxSize()) {
        val points = 1.dp.toPx()
        for (range in timeline.removedRanges) {
            val start = track.position(range.start).toFloat().coerceIn(0f, track.width.toFloat())
            val end = track.position(range.end).toFloat().coerceIn(0f, track.width.toFloat())
            drawRect(
                CutShade,
                Offset(start * points, 0f),
                Size((end - start).coerceAtLeast(0f) * points, size.height),
            )
        }
    }
}

@Composable
private fun ClipGaps(timeline: EditTimeline, track: TrimTrack) {
    if (timeline.clips.size < 2) return
    Canvas(Modifier.fillMaxSize()) {
        val points = 1.dp.toPx()
        val gap = 3.dp.toPx()
        timeline.clips.drop(1).forEach { clip ->
            val x = track.position(clip.start).toFloat() * points
            drawRect(ClipGap, Offset(x - gap / 2, 0f), Size(gap, size.height))
        }
    }
}

@Composable
private fun ZoomMarkers(model: StudioEditorModel, track: TrimTrack) {
    if (model.tool != StudioEditorModel.Tool.ZOOM) return
    val project = model.project
    project.zoomSegments.forEachIndexed { index, zoom ->
        val start = track.position(model.timeline.sourceTime(zoom.start)).toFloat()
        val end = track.position(model.timeline.sourceTime(zoom.end)).toFloat()
        val selected = model.selectedZoom == index
        Box(
            Modifier.offset(x = start.dp, y = 0.dp)
                .width((end - start).coerceAtLeast(8f).dp)
                .height(3.dp)
                .clip(RoundedCornerShape(999.dp))
                .background(if (selected) CapColorTokens.Blue else CapColorTokens.DialKnurlDark)
                .clearAndSetSemantics {}
        )
    }
}

@Composable
private fun ClipFrame(
    model: StudioEditorModel,
    timeline: EditTimeline,
    track: TrimTrack,
    index: Int,
    clip: EditRange,
    big: Boolean,
) {
    val start = track.position(clip.start).toFloat().coerceIn(0f, track.width.toFloat())
    val end = track.position(clip.end).toFloat().coerceIn(0f, track.width.toFloat())
    val width = (end - start).coerceAtLeast(1f)
    val selected = model.selectedClip == index
    val label =
        stringResource(R.string.editor_clip_label, index + 1, CapFormat.timestamp(clip.duration))
    Box(
        Modifier.offset(x = start.dp).width(width.dp).fillMaxHeight().semantics {
            contentDescription = label
            role = Role.Button
            this.selected = selected
            onClick {
                model.select(index)
                true
            }
        }
    ) {
        if (selected) {
            Box(
                Modifier.fillMaxSize()
                    .border(2.dp, CapColorTokens.TextDark, RoundedCornerShape(CapThemeRadius))
            )
            TrimHandle(Alignment.CenterStart)
            TrimHandle(Alignment.CenterEnd)
            TrimHandleSemantics(model, track, index, clip, TrimEdge.START, Alignment.CenterStart)
            TrimHandleSemantics(model, track, index, clip, TrimEdge.END, Alignment.CenterEnd)
        }
        if (big && width >= 48f) {
            Text(
                CapFormat.timestamp(clip.duration),
                modifier =
                    Modifier.align(Alignment.BottomStart)
                        .padding(start = 8.dp, bottom = 6.dp)
                        .clip(RoundedCornerShape(6.dp))
                        .background(LabelPill)
                        .padding(horizontal = 6.dp),
                color = CapColorTokens.TextDark,
                style = CapType.smallStrong.monospacedDigit(),
                maxLines = 1,
            )
        }
    }
}

@Composable
private fun BoxScope.TrimHandle(alignment: Alignment) {
    Box(
        Modifier.fillMaxHeight().width(12.dp).align(alignment),
        contentAlignment = alignment,
    ) {
        Box(
            Modifier.width(4.dp)
                .height(20.dp)
                .clip(RoundedCornerShape(999.dp))
                .background(CapColorTokens.TextDark)
                .clearAndSetSemantics {}
        )
    }
}

@Composable
private fun BoxScope.TrimHandleSemantics(
    model: StudioEditorModel,
    track: TrimTrack,
    index: Int,
    clip: EditRange,
    edge: TrimEdge,
    alignment: Alignment,
) {
    val time = if (edge == TrimEdge.START) clip.start else clip.end
    val label =
        stringResource(
            if (edge == TrimEdge.START) R.string.editor_trim_start else R.string.editor_trim_end
        )
    Box(
        Modifier.align(alignment).width(EDGE_REACH.dp).fillMaxHeight().semantics {
            contentDescription = label
            stateDescription = seconds(time)
            progressBarRangeInfo =
                ProgressBarRangeInfo(time.toFloat(), 0f..track.duration.toFloat())
            setProgress { target ->
                val step = if (target > time) ACCESSIBILITY_STEP else -ACCESSIBILITY_STEP
                model.beginTrim()
                model.trim(index, edge, time + step)
                model.endTrim(index, edge)
                true
            }
        }
    )
}

@Composable
private fun Playhead(model: StudioEditorModel, timeline: EditTimeline, track: TrimTrack) {
    if (model.isTrimming) return
    val located = timeline.locate(model.outputTime) ?: return
    val clip = timeline.clips[located.index]
    val raw = track.position(model.playheadSource).toFloat()
    val centre =
        playheadCentre(
            raw,
            track.position(clip.start).toFloat(),
            track.position(clip.end).toFloat(),
        )
    val label = stringResource(R.string.editor_playhead)
    Box(
        Modifier.offset(x = (centre - 1f).dp, y = (-6).dp)
            .width(2.dp)
            .fillMaxHeight()
            .clip(RoundedCornerShape(999.dp))
            .background(CapColorTokens.TextDark)
            .semantics {
                contentDescription = label
                stateDescription = seconds(model.playheadSource)
            }
    )
}

internal fun playheadCentre(raw: Float, start: Float, end: Float): Float {
    val lower = start + 1f
    val upper = end - 1f
    return if (lower <= upper) raw.coerceIn(lower, upper) else (lower + upper) / 2f
}

private suspend fun PointerInputScope.studioGestures(
    model: StudioEditorModel,
    track: TrimTrack,
) {
    val threshold = TrimTrack.DRAG_THRESHOLD.dp.toPx()
    awaitEachGesture {
        val down = awaitFirstDown()
        val origin = down.position.x / density
        var drag: StudioDrag? = null
        while (true) {
            val event = awaitPointerEvent()
            val change = event.changes.firstOrNull { it.id == down.id } ?: break
            val position = change.position.x / density
            if (!change.pressed) {
                if (drag == null) tapTimeline(model, track, origin.toDouble())
                break
            }
            if (drag == null && abs(change.position.x - down.position.x) < threshold) continue
            if (drag == null) {
                drag = beginDrag(model, track, origin.toDouble())
                if (drag == null) break
            }
            change.consume()
            when (val current = drag) {
                StudioDrag.Scrub -> model.scrubSource(track.time(position.toDouble()))
                is StudioDrag.Trim ->
                    model.trim(
                        current.clip,
                        current.edge,
                        track.time(track.edge(current.edge, position.toDouble())),
                    )
            }
        }
        when (val current = drag) {
            StudioDrag.Scrub -> model.endScrub()
            is StudioDrag.Trim -> model.endTrim(current.clip, current.edge)
            null -> {}
        }
    }
}

private fun beginDrag(
    model: StudioEditorModel,
    track: TrimTrack,
    origin: Double,
): StudioDrag? {
    val index = model.selectedClip?.takeIf { it in model.timeline.clips.indices }
    if (index != null) {
        val clip = model.timeline.clips[index]
        val start = track.position(clip.start)
        val end = track.position(clip.end)
        val startDistance = abs(origin - start)
        val endDistance = abs(origin - end)
        if (minOf(startDistance, endDistance) <= EDGE_REACH) {
            model.beginTrim()
            return StudioDrag.Trim(
                index,
                if (startDistance <= endDistance) TrimEdge.START else TrimEdge.END,
            )
        }
    }
    model.beginScrub()
    return StudioDrag.Scrub
}

private fun tapTimeline(model: StudioEditorModel, track: TrimTrack, position: Double) {
    val shown = model.displayedTimeline
    val time = track.time(position).coerceIn(0.0, shown.sourceDuration)
    shown.clipIndex(time)?.let(model::select)
    model.seekSource(time)
}
