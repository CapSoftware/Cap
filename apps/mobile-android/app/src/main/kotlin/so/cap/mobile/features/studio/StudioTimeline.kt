package so.cap.mobile.features.studio

import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxScope
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.width
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.RoundRect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.clipPath
import androidx.compose.ui.input.pointer.PointerInputScope
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.ProgressBarRangeInfo
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.onClick
import androidx.compose.ui.semantics.progressBarRangeInfo
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.setProgress
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.text.drawText
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.unit.dp
import kotlin.math.abs
import kotlin.math.min
import so.cap.kit.CapFormat
import so.cap.kit.EditRange
import so.cap.kit.EditTimeline
import so.cap.kit.TrimEdge
import so.cap.kit.TrimTrack
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapColorTokens
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.monospacedDigit
import so.cap.mobile.features.edit.seconds

private val ClipFill = Color(0xFF222222)
private val ClipStripe = Color(0xFF2F2F2F)
private val CutFill = Color(0xFF181818)
private val ZoomMarker = CapColorTokens.Blue
private val Foreground = CapColorTokens.TextDark
private val QuietLabel = CapColorTokens.SecondaryTextDark
private val ClipRadius = 12.dp
private val ClipGap = 3.dp
private val StripeSpacing = 26.dp
private val StripeWidth = 1.dp
private val LabelStart = 10.dp
private val SelectedLabelStart = 12.dp
private val LabelBaseline = 10.5.dp
private val HandleWidth = 3.dp
private val HandleHeight = 20.dp
private val HandleInset = 6.dp
private val SelectedBorder = 2.dp
private val PlayheadWidth = 2.dp
private val PlayheadReach = 6.dp
private val MarkerHeight = 2.dp
private val MarkerRise = 7.dp
private val MinMarkerWidth = 8.dp
private const val EDGE_REACH = 22.0
private const val ACCESSIBILITY_STEP = 0.5

private sealed interface StudioDrag {
    data object Scrub : StudioDrag

    data class Trim(val clip: Int, val edge: TrimEdge) : StudioDrag
}

private class Block(val range: EditRange, val clip: Int?, val left: Float, val right: Float)

@Composable
fun StudioTimeline(model: StudioEditorModel, big: Boolean, modifier: Modifier = Modifier) {
    val measurer = rememberTextMeasurer()
    val labelStyle = CapType.smallStrong.monospacedDigit()
    BoxWithConstraints(modifier) {
        val width = maxWidth.value
        val shown = model.displayedTimeline
        val track = TrimTrack(shown.sourceDuration, width.toDouble())
        val timelineLabel = stringResource(R.string.editor_timeline)
        val selected = model.selectedClip?.takeIf { it in shown.clips.indices }
        val zooms =
            if (model.tool == StudioEditorModel.Tool.ZOOM) {
                model.project.zoomSegments.map { zoom ->
                    track.position(model.timeline.sourceTime(zoom.start)).toFloat() to
                        track.position(model.timeline.sourceTime(zoom.end)).toFloat()
                }
            } else emptyList()
        val playhead =
            if (model.isTrimming) null
            else {
                shown.locate(model.outputTime)?.let { located ->
                    val clip = shown.clips[located.index]
                    val inset = ClipGap.value / 2
                    playheadCentre(
                        track.position(model.playheadSource).toFloat(),
                        track.position(clip.start).toFloat() + inset,
                        track.position(clip.end).toFloat() - inset,
                    )
                }
            }
        val labels =
            if (big) {
                shown.clips.map { clip ->
                    measurer.measure(CapFormat.timestamp(clip.duration), labelStyle, maxLines = 1)
                }
            } else emptyList()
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
                .drawBehind {
                    val blocks = blocks(shown, track)
                    blocks.forEach { block ->
                        if (block.clip == null) drawCut(block) else drawClip(block)
                    }
                    blocks.forEach { block ->
                        val clip = block.clip ?: return@forEach
                        if (clip == selected) drawSelection(block)
                        labels.getOrNull(clip)?.let { drawLabel(block, it, clip == selected) }
                    }
                    if (zooms.isNotEmpty()) drawZooms(zooms)
                    playhead?.let { drawPlayhead(it, rising = zooms.isNotEmpty()) }
                }
        ) {
            shown.clips.forEachIndexed { index, clip ->
                ClipSemantics(model, track, index, clip, index == selected)
            }
            if (playhead != null) PlayheadSemantics(model, playhead)
        }
    }
}

private fun DrawScope.blocks(timeline: EditTimeline, track: TrimTrack): List<Block> {
    val ranges =
        (timeline.clips.mapIndexed { index, clip -> clip to index } +
                timeline.removedRanges.map { it to null })
            .sortedBy { it.first.start }
    val half = ClipGap.toPx() / 2
    val points = 1.dp.toPx()
    return ranges.mapIndexedNotNull { index, (range, clip) ->
        val left = track.position(range.start).toFloat() * points + if (index > 0) half else 0f
        val right =
            track.position(range.end).toFloat() * points -
                if (index < ranges.lastIndex) half else 0f
        if (right - left < 1f) null else Block(range, clip, left, right)
    }
}

private fun DrawScope.shape(block: Block): RoundRect {
    val radius = min(ClipRadius.toPx(), min(block.right - block.left, size.height) / 2)
    return RoundRect(block.left, 0f, block.right, size.height, CornerRadius(radius))
}

private fun DrawScope.drawCut(block: Block) {
    drawPath(Path().apply { addRoundRect(shape(block)) }, CutFill)
}

private fun DrawScope.drawClip(block: Block) {
    val outline = Path().apply { addRoundRect(shape(block)) }
    drawPath(outline, ClipFill)
    clipPath(outline) {
        val spacing = StripeSpacing.toPx()
        val stripe = StripeWidth.toPx()
        var x = block.left + spacing
        while (x < block.right) {
            drawRect(ClipStripe, Offset(x, 0f), Size(stripe, size.height))
            x += spacing
        }
    }
}

private fun DrawScope.drawSelection(block: Block) {
    val border = SelectedBorder.toPx()
    val outer = shape(block)
    val inset =
        RoundRect(
            outer.left + border / 2,
            outer.top + border / 2,
            outer.right - border / 2,
            outer.bottom - border / 2,
            CornerRadius((outer.topLeftCornerRadius.x - border / 2).coerceAtLeast(0f)),
        )
    drawPath(Path().apply { addRoundRect(inset) }, Foreground, style = Stroke(border))
    val handle = Size(HandleWidth.toPx(), min(HandleHeight.toPx(), size.height - border * 4))
    val top = (size.height - handle.height) / 2
    val corner = CornerRadius(handle.width / 2)
    val reach = HandleInset.toPx()
    if (block.right - block.left < reach * 2 + handle.width * 2) return
    drawRoundRect(Foreground, Offset(block.left + reach, top), handle, corner)
    drawRoundRect(Foreground, Offset(block.right - reach - handle.width, top), handle, corner)
}

private fun DrawScope.drawLabel(block: Block, label: TextLayoutResult, selected: Boolean) {
    val start = (if (selected) SelectedLabelStart else LabelStart).toPx()
    if (start * 2 + label.size.width > block.right - block.left) return
    val baseline = size.height - LabelBaseline.toPx()
    if (baseline - label.firstBaseline < 0f) return
    drawText(
        label,
        color = if (selected) Foreground else QuietLabel,
        topLeft = Offset(block.left + start, baseline - label.firstBaseline),
    )
}

private fun DrawScope.drawZooms(zooms: List<Pair<Float, Float>>) {
    val points = 1.dp.toPx()
    val height = MarkerHeight.toPx()
    val top = -MarkerRise.toPx()
    zooms.forEach { (start, end) ->
        val width = ((end - start) * points).coerceAtLeast(MinMarkerWidth.toPx())
        drawRoundRect(
            ZoomMarker,
            Offset(start * points, top),
            Size(width, height),
            CornerRadius(height / 2),
        )
    }
}

private fun DrawScope.drawPlayhead(centre: Float, rising: Boolean) {
    val width = PlayheadWidth.toPx()
    val top = -(if (rising) MarkerRise else PlayheadReach).toPx()
    val bottom = size.height + PlayheadReach.toPx()
    drawRoundRect(
        Foreground,
        Offset(centre * 1.dp.toPx() - width / 2, top),
        Size(width, bottom - top),
        CornerRadius(width / 2),
    )
}

@Composable
private fun BoxScope.ClipSemantics(
    model: StudioEditorModel,
    track: TrimTrack,
    index: Int,
    clip: EditRange,
    selected: Boolean,
) {
    val start = track.position(clip.start).toFloat().coerceIn(0f, track.width.toFloat())
    val end = track.position(clip.end).toFloat().coerceIn(0f, track.width.toFloat())
    val label =
        stringResource(R.string.editor_clip_label, index + 1, CapFormat.timestamp(clip.duration))
    Box(
        Modifier.offset(x = start.dp)
            .width((end - start).coerceAtLeast(1f).dp)
            .fillMaxHeight()
            .semantics {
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
            TrimHandleSemantics(model, track, index, clip, TrimEdge.START, Alignment.CenterStart)
            TrimHandleSemantics(model, track, index, clip, TrimEdge.END, Alignment.CenterEnd)
        }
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
private fun PlayheadSemantics(model: StudioEditorModel, centre: Float) {
    val label = stringResource(R.string.editor_playhead)
    Box(
        Modifier.offset(x = (centre - 1f).dp).width(PlayheadWidth).fillMaxHeight().semantics {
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
    if (model.tool == null) shown.clipIndex(time)?.let(model::select)
    model.seekSource(time)
}
