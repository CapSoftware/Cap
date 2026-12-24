package so.cap.mobile.features.studio

import androidx.compose.foundation.layout.Box
import androidx.compose.runtime.Composable
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.layout.layout
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.CustomAccessibilityAction
import androidx.compose.ui.semantics.ProgressBarRangeInfo
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.customActions
import androidx.compose.ui.semantics.onClick
import androidx.compose.ui.semantics.progressBarRangeInfo
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.setProgress
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.unit.Constraints
import kotlin.math.roundToInt
import so.cap.kit.BlockDrag
import so.cap.kit.CapFormat
import so.cap.kit.ClipSpan
import so.cap.kit.EditTimeline
import so.cap.kit.TrimEdge
import so.cap.mobile.R

/**
 * What TalkBack, Switch Access and tests see on the drawn timeline: every clip, handle and block
 * near the hand, where it was drawn when the film last came to rest.
 */
@Composable
internal fun TimelineAccess(view: TimelineView, modifier: Modifier = Modifier) {
    val near by
        remember(view) {
            derivedStateOf {
                val reach = if (view.scale > 0) view.width / view.scale else 0.0
                view.spans.filter {
                    it.end > view.restedAt - reach && it.start < view.restedAt + reach
                }
            }
        }
    Box(modifier) {
        for (span in near) key(span.index) { ClipAccess(view, span) }
        view.rows.forEachIndexed { index, row ->
            key(row.lane.name) { LaneAccess(view, index, row.lane, row.height) }
        }
    }
}

private fun Modifier.across(
    view: TimelineView,
    start: Double,
    end: Double,
    top: () -> Float,
    height: () -> Float,
    grow: Float = 0f,
): Modifier = layout { measurable, constraints ->
    fun place(at: Double) =
        (view.centre + (at - view.restedAt) * view.scale).coerceIn(0.0, view.width.toDouble())
    val left = (place(start) - grow).coerceAtLeast(0.0).roundToInt()
    val right = (place(end) + grow).roundToInt()
    val placed =
        measurable.measure(
            Constraints.fixed(
                (right - left).coerceAtLeast(1),
                height().roundToInt().coerceAtLeast(1),
            )
        )
    layout(constraints.maxWidth, constraints.maxHeight) { placed.place(left, top().roundToInt()) }
}

@Composable
private fun ClipAccess(view: TimelineView, span: ClipSpan) {
    val model = view.model
    val index = span.index
    val picked = model.activeClip == index
    val label =
        stringResource(R.string.editor_clip_label, index + 1, CapFormat.timestamp(span.duration))
    val split = stringResource(R.string.timeline_split_here)
    val earlier = stringResource(R.string.timeline_move_earlier)
    val later = stringResource(R.string.timeline_move_later)
    val delete = stringResource(R.string.studio_delete)
    val top = { view.ruler }
    val height = { view.filmHeight }
    Box(
        Modifier.across(view, span.start, span.end, top, height).semantics {
            contentDescription = label
            role = Role.Button
            selected = picked
            onClick {
                model.select(TimelineSelection.Clip(index))
                if (model.outputTime !in span.start..span.end) model.seek(span.start)
                true
            }
            customActions = buildList {
                val under = model.timeline.locate(model.outputTime)?.index == index
                if (under && model.canSplit)
                    add(CustomAccessibilityAction(split) { model.splitAt(model.outputTime) })
                if (index > 0)
                    add(
                        CustomAccessibilityAction(earlier) {
                            model.moveClip(index, index - 1)
                            true
                        }
                    )
                if (index < model.timeline.clips.lastIndex)
                    add(
                        CustomAccessibilityAction(later) {
                            model.moveClip(index, index + 1)
                            true
                        }
                    )
                if (model.timeline.clips.size > 1)
                    add(
                        CustomAccessibilityAction(delete) {
                            model.select(TimelineSelection.Clip(index))
                            model.deleteSelected()
                            true
                        }
                    )
            }
        }
    )
    if (picked) {
        HandleAccess(view, span, TrimEdge.START)
        HandleAccess(view, span, TrimEdge.END)
    }
}

@Composable
private fun HandleAccess(view: TimelineView, span: ClipSpan, edge: TrimEdge) {
    val model = view.model
    val start = edge == TrimEdge.START
    val clip = span.source
    val at = if (start) clip.start else clip.end
    val label = stringResource(if (start) R.string.editor_trim_start else R.string.editor_trim_end)
    val shorter = stringResource(R.string.timeline_trim_frame_shorter)
    val longer = stringResource(R.string.timeline_trim_frame_longer)
    val spoken = stringResource(R.string.timeline_clip_length, CapFormat.precise(span.duration))
    val allowed =
        if (start)
            model.timeline.earliestStart(span.index)..(clip.end - EditTimeline.MINIMUM_CLIP)
                    .coerceAtLeast(clip.start)
        else
            (clip.start + EditTimeline.MINIMUM_CLIP).coerceAtMost(clip.end)..model.timeline
                    .latestEnd(span.index)
    fun trim(to: Double): Boolean {
        model.beginTrim()
        model.trim(span.index, edge, to)
        model.endTrim(span.index, edge)
        return true
    }
    val edgeTime = if (start) span.start else span.end
    Box(
        Modifier.across(
                view,
                edgeTime,
                edgeTime,
                { view.ruler },
                { view.filmHeight },
                grow = 24 * view.density,
            )
            .semantics {
                contentDescription = label
                stateDescription = spoken
                progressBarRangeInfo =
                    ProgressBarRangeInfo(
                        at.toFloat(),
                        allowed.start.toFloat()..allowed.endInclusive.toFloat(),
                    )
                setProgress { trim(it.toDouble()) }
                val inward = if (start) FRAME else -FRAME
                customActions =
                    listOf(
                        CustomAccessibilityAction(shorter) { trim(at + inward) },
                        CustomAccessibilityAction(longer) { trim(at - inward) },
                    )
            }
    )
}

@Composable
private fun LaneAccess(view: TimelineView, laneAt: Int, lane: TimelineLane, height: Float) {
    val model = view.model
    val earlier = stringResource(R.string.timeline_move_earlier)
    val later = stringResource(R.string.timeline_move_later)
    val longer = stringResource(R.string.timeline_make_longer)
    val shorter = stringResource(R.string.timeline_make_shorter)
    val near by
        remember(view, lane) {
            derivedStateOf {
                val reach = if (view.scale > 0) view.width / view.scale else 0.0
                lane.blocks.indices.filter {
                    lane.blocks[it].end > view.restedAt - reach &&
                        lane.blocks[it].start < view.restedAt + reach
                }
            }
        }
    for (index in near) {
        val block = lane.blocks[index]
        val selection = lane.selection(index)
        Box(
            Modifier.across(
                    view,
                    block.start,
                    block.end,
                    { view.laneTop(laneAt) },
                    { height },
                )
                .semantics {
                    contentDescription = block.description
                    stateDescription = CapFormat.timestamp(block.start)
                    role = Role.Button
                    selected = model.selection == selection
                    onClick {
                        block.onTap?.let {
                            it()
                            return@onClick true
                        }
                        model.select(selection)
                        if (model.outputTime !in block.start..block.end) model.seek(block.start)
                        true
                    }
                    val editing = lane.editing?.takeIf { block.parts.isNotEmpty() }
                    if (editing == null) return@semantics
                    fun nudge(from: Double, to: Double): Boolean {
                        val low = editing.earliest(index)
                        val high = editing.latest(index)
                        if (from < low || to > high || to - from < editing.minimum) return false
                        editing.drag(index, from, to)
                        editing.finish()
                        return true
                    }
                    customActions = buildList {
                        if (BlockDrag.Part.BODY in block.parts) {
                            this +=
                                CustomAccessibilityAction(earlier) {
                                    nudge(block.start - STEP, block.end - STEP)
                                }
                            this +=
                                CustomAccessibilityAction(later) {
                                    nudge(block.start + STEP, block.end + STEP)
                                }
                        }
                        if (BlockDrag.Part.END in block.parts) {
                            this +=
                                CustomAccessibilityAction(longer) {
                                    nudge(block.start, block.end + STEP)
                                }
                            this +=
                                CustomAccessibilityAction(shorter) {
                                    nudge(block.start, block.end - STEP)
                                }
                        }
                    }
                }
        )
    }
}

private const val STEP = 0.25
private const val FRAME = 1.0 / 30
