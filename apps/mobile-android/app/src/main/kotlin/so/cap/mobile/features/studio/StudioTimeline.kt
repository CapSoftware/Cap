package so.cap.mobile.features.studio

import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxScope
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.absoluteOffset
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.width
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.AbsoluteAlignment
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
import androidx.compose.ui.graphics.drawscope.translate
import androidx.compose.ui.input.pointer.PointerInputScope
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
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
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.monospacedDigit
import so.cap.mobile.features.edit.seconds

private val ClipStripe = Color.White.copy(alpha = 0.055f)
private val ClipRadius = 9.dp
private val ClipGap = 3.dp
private val StripeSpacing = 13.dp
private val StripeWidth = 1.dp
private val HandleWidth = 14.dp
private val SelectedBorder = 2.dp
private val PlayheadWidth = 2.dp
private val MarkerHeight = 2.dp
private const val EDGE_REACH = 48.0

private sealed interface StudioDrag {
    data object Scrub : StudioDrag

    data class Trim(val clip: Int, val edge: TrimEdge, val grabOffset: Double) : StudioDrag
}

private class Block(val clip: Int?, val left: Float, val right: Float)

@Composable
fun StudioTimeline(
    model: StudioEditorModel,
    big: Boolean,
    modifier: Modifier = Modifier,
    interactive: Boolean = true,
) {
    val measurer = rememberTextMeasurer()
    val labelStyle = CapType.secondary.monospacedDigit()
    val colors = CapTheme.colors
    val marker = painterResource(R.drawable.ic_cap_time_marker)
    BoxWithConstraints(if (interactive) modifier else modifier.clearAndSetSemantics {}) {
        val width = maxWidth.value
        val shown = model.displayedTimeline
        val track = TrimTrack(shown.sourceDuration, width.toDouble())
        val timelineLabel = stringResource(R.string.editor_timeline)
        val selected = model.activeClip.takeIf { model.tool == null }
        val laneHeight = if (big) 50.dp else 48.dp
        val laneTop = minOf(if (big) 31.dp else 24.dp, maxHeight - laneHeight)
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
            remember(shown.clips, measurer, labelStyle) {
                shown.clips.map { clip ->
                    measurer.measure(CapFormat.timestamp(clip.duration), labelStyle, maxLines = 1)
                }
            }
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
                .then(
                    if (interactive)
                        Modifier.pointerInput(model, width, track.duration, laneTop) {
                            studioGestures(model, track, laneTop.toPx())
                        }
                    else Modifier
                )
                .drawBehind {
                    val top = laneTop.toPx()
                    val lane = laneHeight.toPx()
                    val x = playhead?.dp?.toPx()
                    val steps = (size.width / 9.dp.toPx()).toInt().coerceAtLeast(1)
                    for (i in 0..steps) {
                        val tick = size.width * i / steps
                        val major = i % 5 == 0
                        drawLine(
                            colors.onCanvasSecondary.copy(alpha = if (major) 1f else 0.6f),
                            Offset(tick, 6.dp.toPx()),
                            Offset(tick, (if (major) 17.dp else 11.dp).toPx()),
                            1.dp.toPx(),
                        )
                    }
                    val blocks = blocks(shown, track)
                    translate(top = top) {
                        blocks.forEach { block ->
                            val clip = block.clip
                            val active = clip != null && clip == selected
                            val fill =
                                when {
                                    clip == null -> colors.tray
                                    active -> colors.action
                                    else -> colors.selectedTray
                                }
                            drawClip(block, lane, fill, active)
                            if (clip != null) drawLabel(block, labels[clip], lane, active, x)
                        }
                    }
                    zooms.forEach { (start, end) ->
                        drawRoundRect(
                            colors.link,
                            Offset(start.dp.toPx(), top - 6.dp.toPx()),
                            Size((end - start).dp.toPx(), MarkerHeight.toPx()),
                            CornerRadius(1.dp.toPx()),
                        )
                    }
                    if (x != null) {
                        drawLine(
                            colors.playhead,
                            Offset(x, 16.dp.toPx()),
                            Offset(x, minOf(size.height, top + lane + 9.dp.toPx())),
                            PlayheadWidth.toPx(),
                        )
                        translate(left = x - 7.dp.toPx()) {
                            with(marker) { draw(Size(14.dp.toPx(), 36.dp.toPx())) }
                        }
                    }
                },
            contentAlignment = AbsoluteAlignment.TopLeft,
        ) {
            if (model.tool == null) {
                Box(
                    Modifier.absoluteOffset(y = laneTop).height(laneHeight).fillMaxSize(),
                    contentAlignment = AbsoluteAlignment.TopLeft,
                ) {
                    shown.clips.forEachIndexed { index, clip ->
                        ClipSemantics(model, track, index, clip, index == selected)
                    }
                }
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
        if (right - left < 1f) null else Block(clip, left, right)
    }
}

private fun DrawScope.drawClip(block: Block, lane: Float, fill: Color, selected: Boolean) {
    val width = block.right - block.left
    val radius = min(ClipRadius.toPx(), width / 2)
    val outline =
        Path().apply {
            addRoundRect(RoundRect(block.left, 0f, block.right, lane, CornerRadius(radius)))
        }
    drawPath(outline, fill)
    if (block.clip == null) return
    clipPath(outline) {
        val spacing = StripeSpacing.toPx()
        val stripe = StripeWidth.toPx()
        var x = block.left + spacing
        while (x < block.right) {
            drawRect(ClipStripe, Offset(x, 0f), Size(stripe, lane))
            x += spacing
        }
        if (selected) {
            drawPath(outline, Color.White, style = Stroke(SelectedBorder.toPx() * 2))
            val handle = minOf(HandleWidth.toPx(), width / 3)
            for (left in listOf(block.left, block.right - handle)) {
                drawRect(Color.White, Offset(left, 0f), Size(handle, lane))
                if (handle >= 6.dp.toPx()) {
                    drawRoundRect(
                        fill,
                        Offset(left + handle / 2 - 1.5.dp.toPx(), lane / 2 - 8.dp.toPx()),
                        Size(3.dp.toPx(), 16.dp.toPx()),
                        CornerRadius(1.5.dp.toPx()),
                    )
                }
            }
        }
    }
}

private fun DrawScope.drawLabel(
    block: Block,
    label: TextLayoutResult,
    lane: Float,
    selected: Boolean,
    playhead: Float?,
) {
    val inset = (if (selected) 18.dp else 5.dp).toPx()
    val width = label.size.width
    val left = (block.left + block.right - width) / 2
    if (left < block.left + inset || label.size.height > lane) return
    if (playhead != null && playhead in (left - 4.dp.toPx())..(left + width + 4.dp.toPx())) return
    drawText(label, color = Color.White, topLeft = Offset(left, (lane - label.size.height) / 2))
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
        Modifier.absoluteOffset(x = start.dp)
            .width((end - start).coerceAtLeast(1f).dp)
            .fillMaxHeight()
            .semantics {
                contentDescription = label
                role = Role.Button
                this.selected = selected
                onClick {
                    if (model.isPlaying) model.pause()
                    model.select(index)
                    if (model.timeline.locate(model.outputTime)?.index != index)
                        model.seek(model.timeline.outputStarts[index])
                    true
                }
            }
    ) {
        if (selected) {
            TrimHandleSemantics(
                model,
                index,
                clip,
                TrimEdge.START,
                AbsoluteAlignment.CenterLeft,
            )
            TrimHandleSemantics(
                model,
                index,
                clip,
                TrimEdge.END,
                AbsoluteAlignment.CenterRight,
            )
        }
    }
}

@Composable
private fun BoxScope.TrimHandleSemantics(
    model: StudioEditorModel,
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
    val allowed =
        if (edge == TrimEdge.START) {
            model.timeline.earliestStart(index).toFloat()..(clip.end - EditTimeline.MINIMUM_CLIP)
                    .coerceAtLeast(clip.start)
                    .toFloat()
        } else {
            (clip.start + EditTimeline.MINIMUM_CLIP).coerceAtMost(clip.end).toFloat()..model
                    .timeline
                    .latestEnd(index)
                    .toFloat()
        }
    Box(
        Modifier.align(alignment).width(EDGE_REACH.dp).fillMaxHeight().semantics {
            contentDescription = label
            stateDescription = seconds(time)
            progressBarRangeInfo = ProgressBarRangeInfo(time.toFloat(), allowed)
            setProgress { target ->
                model.beginTrim()
                model.trim(index, edge, target.toDouble())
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
        Modifier.absoluteOffset(x = (centre - 1f).dp)
            .width(PlayheadWidth)
            .fillMaxHeight()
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
    laneTop: Float,
) {
    val threshold = TrimTrack.DRAG_THRESHOLD.dp.toPx()
    awaitEachGesture {
        val down = awaitFirstDown()
        val origin = (down.position.x / density).toDouble()
        val inLane = down.position.y >= laneTop && model.tool == null
        var drag: StudioDrag? = null
        try {
            while (true) {
                val event = awaitPointerEvent()
                val change = event.changes.firstOrNull { it.id == down.id } ?: break
                if (change.isConsumed || event.changes.size != 1) break
                val position = (change.position.x / density).toDouble()
                if (drag == null && abs(change.position.x - down.position.x) < threshold) {
                    if (!change.pressed) {
                        val time = track.time(origin).coerceIn(0.0, track.duration)
                        if (model.isPlaying) model.pause()
                        if (inLane) model.select(model.timeline.clipIndex(time))
                        model.seekSource(time)
                        break
                    }
                    continue
                }
                val current = drag ?: beginDrag(model, track, origin, inLane).also { drag = it }
                change.consume()
                when (current) {
                    StudioDrag.Scrub -> model.scrubSource(track.time(position))
                    is StudioDrag.Trim ->
                        model.trim(
                            current.clip,
                            current.edge,
                            track.time(position + current.grabOffset),
                        )
                }
                if (!change.pressed) break
            }
        } finally {
            when (val current = drag) {
                StudioDrag.Scrub -> model.endScrub()
                is StudioDrag.Trim -> model.endTrim(current.clip, current.edge)
                null -> Unit
            }
        }
    }
}

private fun beginDrag(
    model: StudioEditorModel,
    track: TrimTrack,
    origin: Double,
    inLane: Boolean,
): StudioDrag {
    val index = model.activeClip?.takeIf { inLane }
    if (index != null) {
        val clip = model.timeline.clips[index]
        val start = track.position(clip.start)
        val end = track.position(clip.end)
        val startDistance = abs(origin - start)
        val endDistance = abs(origin - end)
        val touched = model.timeline.clipIndex(track.time(origin))
        val distance = minOf(startDistance, endDistance)
        val onPlayhead = abs(track.position(model.playheadSource) - origin) < 12.0
        if (
            (touched == null || touched == index || origin in start..end) &&
                distance <= EDGE_REACH &&
                (!onPlayhead || distance <= HandleWidth.value)
        ) {
            model.beginTrim()
            return if (startDistance <= endDistance)
                StudioDrag.Trim(index, TrimEdge.START, start - origin)
            else StudioDrag.Trim(index, TrimEdge.END, end - origin)
        }
    }
    model.beginScrub()
    return StudioDrag.Scrub
}
