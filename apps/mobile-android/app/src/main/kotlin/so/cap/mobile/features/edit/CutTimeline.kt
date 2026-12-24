package so.cap.mobile.features.edit

import androidx.compose.animation.core.AnimationState
import androidx.compose.animation.core.animateDecay
import androidx.compose.animation.rememberSplineBasedDecay
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.calculateZoom
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.absoluteOffset
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableDoubleStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.AbsoluteAlignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.RoundRect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.PathFillType
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.clipPath
import androidx.compose.ui.input.pointer.PointerInputScope
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.input.pointer.util.VelocityTracker
import androidx.compose.ui.platform.LocalDensity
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
import androidx.compose.ui.text.TextMeasurer
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.drawText
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import kotlin.math.abs
import kotlin.math.floor
import kotlin.math.roundToInt
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.filterNotNull
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import so.cap.kit.CapFormat
import so.cap.kit.CutSeam
import so.cap.kit.EditRange
import so.cap.kit.FilmstripPlan
import so.cap.kit.PlaybackClock
import so.cap.kit.TimelineAxis
import so.cap.kit.TimelineRuler
import so.cap.kit.TimelineScale
import so.cap.kit.TrimEdge
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapColors
import so.cap.mobile.designsystem.CapHaptics
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.drawCapHand
import so.cap.mobile.designsystem.monospacedDigit
import so.cap.mobile.designsystem.rememberCapHaptics
import so.cap.mobile.features.studio.FilmFrames
import so.cap.mobile.features.studio.FilmSound

private val FilmHeight = 56.dp
private val WaveHeight = 22.dp
private val LaneHeight = FilmHeight + WaveHeight
private val RulerSpace = 10.dp
private val ChipSpace = 10.dp
private val ChipGap = 8.dp
private val Corner = 10.dp
private val HandleWidth = 14.dp
private val HandleReach = 26.dp
private val PartGap = 2.dp
private val BarPitch = 4.dp

/**
 * Everything the timeline draws from, kept out of composition so that moving the film only draws.
 */
@Stable
private class CutFilm(
    val model: EditorModel,
    val motion: CutMotion,
    private val density: Density,
    val haptics: CapHaptics,
    private val lineHeight: Dp,
) {
    var width by mutableDoubleStateOf(0.0)
    var tile by mutableDoubleStateOf(1.0)
    private var chosenScale by mutableDoubleStateOf(0.0)
    private var clock by mutableStateOf<Double?>(null)

    private val limits by derivedStateOf {
        TimelineScale(model.timeline.sourceDuration, width, tile)
    }

    val scale: Double
        get() = if (chosenScale > 0) limits.clamp(chosenScale) else limits.initial

    val axis: TimelineAxis
        get() {
            val time =
                if (motion.isMoving || model.isTrimming || model.isScrubbing) motion.hand
                else clock ?: model.outputTime
            return TimelineAxis(time, scale, width / 2)
        }

    fun zoom(by: Float) {
        chosenScale = limits.clamp(scale * by)
    }

    suspend fun followPlayback() {
        val clock = PlaybackClock(model.outputTime)
        var last = withFrameNanos { it }
        try {
            while (true) {
                withFrameNanos { now ->
                    val end = model.timeline.outputDuration
                    this.clock = clock.advance((now - last) / 1e9, model.outputTime, end)
                    last = now
                }
            }
        } finally {
            this.clock = null
        }
    }

    /** The numbers and marks grow with the text size, so they never touch the film. */
    val ruler: Dp
        get() = lineHeight + RulerSpace

    val chip: Dp
        get() = lineHeight + ChipSpace

    val height: Dp
        get() = ruler + LaneHeight + ChipGap + chip + ChipGap

    fun px(dp: Dp): Float = with(density) { dp.toPx() }

    fun partAt(x: Double): Int? {
        val time = axis.time(x)
        val starts = model.timeline.outputStarts
        if (time < 0 || time > model.timeline.outputDuration) return null
        return starts.indexOfLast { it <= time }.takeIf { it >= 0 }
    }

    /** The cuts as their chips were last drawn, from left to right. */
    var chips: List<Chip> = emptyList()

    class Chip(val seam: CutSeam, val left: Float, val right: Float)

    fun seamAt(x: Double): CutSeam? {
        val reach = px(CapTheme.touchTarget) / 2
        return chips
            .map { it to abs((it.left + it.right) / 2 - x) }
            .filter { (chip, away) -> away <= maxOf(reach, (chip.right - chip.left) / 2) }
            .minByOrNull { (_, away) -> away }
            ?.first
            ?.seam
    }

    /** How far a chip [wide] pixels wide starts from its cut: under the film, never beside it. */
    fun chipOffset(seam: CutSeam, wide: Float): Float =
        when {
            seam.removed.start <= 0.0 -> 0f
            seam.removed.end >= model.timeline.sourceDuration -> -wide
            else -> -wide / 2
        }

    fun edgeAt(x: Double): TrimEdge? {
        val part = model.activePart ?: return null
        val starts = model.timeline.outputStarts
        val start = axis.position(starts[part])
        val end = axis.position(starts[part] + model.timeline.clips[part].duration)
        val reach = px(HandleReach)
        val toStart = abs(x - start)
        val toEnd = abs(x - end)
        return when {
            minOf(toStart, toEnd) > reach -> null
            toStart < toEnd || (toStart == toEnd && x < start) -> TrimEdge.START
            else -> TrimEdge.END
        }
    }

    fun scrubTo(time: Double) {
        val before = model.outputTime
        model.scrub(time)
        val after = model.outputTime
        if (before == after) return
        val from = minOf(before, after)
        val to = maxOf(before, after)
        val seams = model.timeline.outputStarts
        if ((1..seams.lastIndex).any { seams[it] > from && seams[it] <= to }) haptics.detent()
        else if (after == 0.0 || after == model.timeline.outputDuration) haptics.tick()
    }
}

@Composable
internal fun CutTimeline(
    model: EditorModel,
    motion: CutMotion,
    film: FilmFrames?,
    sound: FilmSound?,
    opening: ImageBitmap?,
    aspect: Float,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
) {
    val density = LocalDensity.current
    val haptics = rememberCapHaptics()
    val measurer = rememberTextMeasurer(cacheSize = 32)
    val colors = CapTheme.colors
    val timeStyle = CapType.label.monospacedDigit()
    val cut =
        remember(model, motion, density, haptics, timeStyle) {
            val line = with(density) { measurer.measure("0:00", timeStyle).size.height.toDp() }
            CutFilm(model, motion, density, haptics, line)
        }
    BoxWithConstraints(modifier.fillMaxWidth().height(cut.height)) {
        cut.width = with(density) { maxWidth.toPx().toDouble() }
        cut.tile = with(density) { FilmHeight.toPx().toDouble() } * aspect
        LaunchedEffect(cut, model.isPlaying) { if (model.isPlaying) cut.followPlayback() }
        LaunchedEffect(cut, film) {
            if (film == null) return@LaunchedEffect
            snapshotFlow { cut.view() }.filterNotNull().distinctUntilChanged().collect(film::look)
        }
        val scope = rememberCoroutineScope()
        val decay = rememberSplineBasedDecay<Float>()
        val label = stringResource(R.string.editor_timeline)
        Box(
            Modifier.fillMaxSize()
                .clipToBounds()
                .testTag("editor-timeline")
                .semantics {
                    contentDescription = label
                    stateDescription = seconds(model.outputTime)
                    progressBarRangeInfo =
                        ProgressBarRangeInfo(
                            model.outputTime.toFloat(),
                            0f..model.timeline.outputDuration.toFloat(),
                        )
                    if (enabled) {
                        setProgress { target ->
                            if (!target.isFinite()) return@setProgress false
                            model.seek(target.toDouble())
                            true
                        }
                    }
                }
                .then(
                    if (enabled)
                        Modifier.pointerInput(cut) {
                            cutGestures(cut, scope) { velocity ->
                                var last = 0f
                                AnimationState(0f, velocity).animateDecay(decay) {
                                    val moved = value - last
                                    last = value
                                    val before = model.outputTime
                                    cut.scrubTo(before - moved / cut.scale)
                                    if (moved != 0f && model.outputTime == before) cancelAnimation()
                                }
                            }
                        }
                    else Modifier
                )
                .drawBehind {
                    drawRuler(cut, measurer, timeStyle, colors)
                    drawFilm(cut, film, sound, opening, colors)
                    drawChips(cut, measurer, timeStyle, colors)
                    drawCapHand(
                        Offset(
                            size.width / 2,
                            cut.ruler.toPx() + LaneHeight.toPx() + 6.dp.toPx(),
                        ),
                        (cut.ruler + LaneHeight + 2.dp).toPx(),
                        colors.playhead,
                    )
                }
        )
        if (enabled) Marks(cut)
    }
}

private fun CutFilm.view(): FilmFrames.View? {
    if (width <= 0) return null
    val timeline = model.displayedTimeline
    val axis = axis
    val from = axis.time(0.0)
    val to = axis.time(width)
    val starts = timeline.outputStarts
    val visible =
        timeline.clips.mapIndexedNotNull { index, clip ->
            val start = maxOf(from, starts[index])
            val end = minOf(to, starts[index] + clip.duration)
            if (end <= start) null
            else EditRange(clip.start + start - starts[index], clip.start + end - starts[index])
        }
    return FilmFrames.View(
        visible,
        FilmstripPlan.step(tile / scale),
        listOf(EditRange(0.0, timeline.sourceDuration)),
        busy = model.isScrubbing || model.isTrimming || model.isPlaying,
    )
}

private suspend fun PointerInputScope.cutGestures(
    cut: CutFilm,
    scope: CoroutineScope,
    fling: suspend (Float) -> Unit,
) {
    val model = cut.model
    var gliding: Job? = null
    awaitEachGesture {
        val down = awaitFirstDown()
        val wasGliding = gliding?.isActive == true
        gliding?.cancel()
        val start = down.position
        val lane = start.y in cut.ruler.toPx()..(cut.ruler + LaneHeight).toPx()
        val edge = if (lane) cut.edgeAt(start.x.toDouble()) else null
        val velocity = VelocityTracker()
        velocity.addPosition(down.uptimeMillis, start)
        val axis = cut.axis
        val from = model.outputTime
        var origin = start.x
        var dragging = false
        var trimming = false
        var pinching = false
        var released = false
        try {
            while (true) {
                val event = awaitPointerEvent()
                if (event.changes.count { it.pressed } > 1 && !trimming) {
                    pinching = true
                    cut.zoom(event.calculateZoom())
                    event.changes.forEach { it.consume() }
                    continue
                }
                val change = event.changes.firstOrNull { it.id == down.id } ?: break
                if (change.isConsumed) break
                if (!change.pressed) {
                    released = true
                    break
                }
                if (pinching) continue
                velocity.addPosition(change.uptimeMillis, change.position)
                val x = change.position.x
                if (!dragging && !trimming) {
                    if (abs(x - origin) < viewConfiguration.touchSlop) continue
                    if (edge != null) {
                        trimming = true
                        cut.haptics.tick()
                        model.beginTrim(
                            checkNotNull(model.activePart),
                            edge,
                            axis.time(origin.toDouble()),
                        )
                    } else {
                        dragging = true
                        origin = x
                        model.beginScrub()
                    }
                }
                change.consume()
                if (trimming) model.trim(axis.time(x.toDouble()))
                else cut.scrubTo(from - (x - origin) / cut.scale)
            }
        } finally {
            when {
                trimming -> model.endTrim()
                dragging && released -> {
                    val speed = velocity.calculateVelocity().x
                    gliding = scope.launch {
                        try {
                            if (abs(speed) > MINIMUM_FLING) fling(speed)
                        } finally {
                            model.endScrub()
                        }
                    }
                }
                dragging -> model.endScrub()
                released && !pinching && !wasGliding -> {
                    val x = start.x.toDouble()
                    val seam = if (lane) null else cut.seamAt(x)
                    if (seam != null) model.select(seam)
                    else model.select(if (lane) cut.partAt(x) else null)
                    cut.haptics.tick()
                }
            }
        }
    }
}

private fun DrawScope.drawRuler(
    cut: CutFilm,
    measurer: TextMeasurer,
    style: TextStyle,
    colors: CapColors,
) {
    val axis = cut.axis
    val end = cut.motion.length
    val widest = measurer.measure(clockLabel(end, 1.0), style).size.width
    val apart = maxOf(64.dp.toPx(), widest + 16.dp.toPx())
    val ruler = TimelineRuler(axis.scale, apart.toDouble())
    val last = minOf(end, axis.time(size.width.toDouble()))
    val small = ruler.step / ruler.marks
    val clear = (widest / 2 + 6.dp.toPx()) / (small * axis.scale)
    var index = ruler.first(axis.time(0.0)) * ruler.marks
    while (index * small <= last) {
        val x = axis.position(index * small).toFloat()
        if (index % ruler.marks == 0) {
            val text = measurer.measure(clockLabel(index * small, ruler.step), style)
            val left = x - text.size.width / 2f
            drawText(
                text,
                colors.onCanvasSecondary,
                Offset(left, 2.dp.toPx()),
                alpha =
                    minOf(
                        1f - nearHand(x, text.size.width / 2f + 12.dp.toPx()),
                        whole(left, left + text.size.width),
                    ),
            )
        } else if (minOf(index % ruler.marks, ruler.marks - index % ruler.marks) >= clear) {
            drawCircle(
                colors.onCanvasSecondary.copy(alpha = 0.55f),
                1.dp.toPx(),
                Offset(x, 2.dp.toPx() + (cut.ruler - RulerSpace).toPx() / 2),
            )
        }
        index++
    }
}

/** A number is gone by the time the edge of the screen would cut into it. */
private fun DrawScope.whole(left: Float, right: Float): Float =
    (minOf(left, size.width - right) / 8.dp.toPx()).coerceIn(0f, 1f)

/** The head of the hand passes over the numbers, so they step aside for it. */
private fun DrawScope.nearHand(x: Float, reach: Float): Float =
    (2f - abs(x - size.width / 2) / reach).coerceIn(0f, 1f)

private fun clockLabel(time: Double, step: Double): String =
    if (step >= 1) CapFormat.timestamp(time)
    else "${CapFormat.timestamp(floor(time + 1e-6))}.${((time + 1e-6) % 1 * 10).toInt()}"

private fun DrawScope.drawFilm(
    cut: CutFilm,
    film: FilmFrames?,
    sound: FilmSound?,
    opening: ImageBitmap?,
    colors: CapColors,
) {
    film?.revision
    val fold = cut.motion.fold
    val progress = cut.motion.progress
    val axis = cut.axis
    val positions = DoubleArray(fold.size + 1)
    fold.positions(progress, positions)
    val top = cut.ruler.toPx()
    val gap = PartGap.toPx() / 2
    var index = 0
    val outline = Path()
    while (index < fold.size) {
        val first = index
        val part = fold.piece(first).part
        index++
        while (index < fold.size && part >= 0 && fold.piece(index).part == part) index++
        val left = axis.position(positions[first]).toFloat() + if (first > 0) gap else 0f
        val right = axis.position(positions[index]).toFloat() - if (index < fold.size) gap else 0f
        if (right - left < 0.5f || right < 0 || left > size.width) continue
        outline.reset()
        val corner = CornerRadius(minOf(Corner.toPx(), (right - left) / 2))
        outline.addRoundRect(RoundRect(left, top, right, top + LaneHeight.toPx(), corner))
        val fade = if (part < 0) fold.piece(first).presence(progress).toFloat() else 1f
        clipPath(outline) {
            drawRect(
                colors.panel,
                Offset(left, top),
                Size(right - left, LaneHeight.toPx()),
                alpha = fade,
            )
            for (at in first until index) {
                val from = axis.position(positions[at]).toFloat()
                val to = axis.position(positions[at + 1]).toFloat()
                drawPiece(
                    cut,
                    fold.piece(at).source,
                    from,
                    to,
                    top,
                    film,
                    sound,
                    opening,
                    colors,
                    fade,
                )
            }
        }
    }
    drawFrames(cut, colors)
}

/**
 * The white frame moves with the film it is around. One that has nothing in common with the last
 * comes as the other goes.
 */
private fun DrawScope.drawFrames(cut: CutFilm, colors: CapColors) {
    val fold = cut.motion.fold
    val progress = cut.motion.progress
    val timeline = fold.timeline
    val part = cut.model.activePart?.takeIf { it in timeline.clips.indices }
    val now = part?.let { timeline.clips[it] }
    val before = cut.motion.framedBefore.takeIf { progress < 1.0 }
    val stays = now != null && before != null && before.end > now.start && before.start < now.end
    fun draw(from: EditRange, to: EditRange, alpha: Float) {
        val gap = PartGap.toPx() / 2
        val inner = if (to.start > timeline.clips.first().start) gap else 0f
        val outer = if (to.end < timeline.clips.last().end) gap else 0f
        val left = cut.axis.position(fold.edge(from.start, to.start, progress)).toFloat() + inner
        val right = cut.axis.position(fold.edge(from.end, to.end, progress)).toFloat() - outer
        if (right - left < 0.5f || right < 0 || left > size.width) return
        drawHandles(left, right, cut.ruler.toPx(), colors, selectedPart(cut.model) != null, alpha)
    }
    if (before != null && !stays) draw(before, before, (1 - progress).toFloat())
    if (now != null) {
        draw(if (stays) before else now, now, if (stays) 1f else progress.toFloat())
    }
}

private fun selectedPart(model: EditorModel): Int? =
    (model.selection as? EditorModel.Selection.Part)?.index

private fun DrawScope.drawPiece(
    cut: CutFilm,
    source: EditRange,
    left: Float,
    right: Float,
    top: Float,
    film: FilmFrames?,
    sound: FilmSound?,
    opening: ImageBitmap?,
    colors: CapColors,
    alpha: Float,
) {
    val scale = cut.scale
    val from = maxOf(left, 0f)
    val to = minOf(right, size.width)
    if (to <= from) return
    fun time(x: Float) = source.start + (x - left) / scale
    fun x(time: Double) = left + ((time - source.start) * scale).toFloat()
    val height = FilmHeight.toPx()
    if (film != null || opening != null) {
        val seconds = cut.tile / scale
        val step = FilmstripPlan.step(seconds)
        val size = IntSize(cut.tile.roundToInt() + 1, height.roundToInt())
        var tile = floor(time(from) / seconds).toInt()
        while (true) {
            val at = x(tile * seconds)
            if (at >= to) break
            val slot = FilmstripPlan.slot(tile * seconds, step)
            val frame = film?.exact(slot) ?: film?.coarser(slot, step)
            (frame?.image ?: opening)?.let { image ->
                drawImage(
                    image,
                    srcSize = IntSize(image.width, image.height),
                    dstOffset = IntOffset(at.roundToInt(), top.roundToInt()),
                    dstSize = size,
                    alpha = alpha,
                )
            }
            tile++
        }
    }
    val peaks = sound?.peaks ?: return
    val pitch = BarPitch.toPx()
    val seconds = pitch / scale
    val base = top + height + WaveHeight.toPx() / 2
    val tallest = WaveHeight.toPx() - 6.dp.toPx()
    var bar = floor(time(from) / seconds).toInt()
    while (true) {
        val at = x(bar * seconds)
        if (at >= to) break
        val level = peaks.peak(bar * seconds, (bar + 1) * seconds)
        val tall = maxOf(2.dp.toPx(), level * tallest)
        drawRoundRect(
            colors.link,
            Offset(at, base - tall / 2),
            Size(2.dp.toPx(), tall),
            CornerRadius(1.dp.toPx()),
            alpha = 0.7f * alpha,
        )
        bar++
    }
}

private fun DrawScope.drawHandles(
    left: Float,
    right: Float,
    top: Float,
    colors: CapColors,
    selected: Boolean,
    alpha: Float,
) {
    val handle = minOf(HandleWidth.toPx(), (right - left) / 3)
    val border = (if (selected) 3.dp else 2.dp).toPx()
    val height = LaneHeight.toPx()
    val frame =
        Path().apply {
            fillType = PathFillType.EvenOdd
            addRoundRect(RoundRect(left, top, right, top + height, CornerRadius(Corner.toPx())))
            addRoundRect(
                RoundRect(
                    left + handle,
                    top + border,
                    right - handle,
                    top + height - border,
                    CornerRadius(4.dp.toPx()),
                )
            )
        }
    drawPath(frame, Color.White, alpha)
    val grip = Size(2.5.dp.toPx(), 18.dp.toPx())
    for (centre in floatArrayOf(left + handle / 2, right - handle / 2)) {
        drawRoundRect(
            colors.viewer,
            Offset(centre - grip.width / 2, top + (height - grip.height) / 2),
            grip,
            CornerRadius(grip.width / 2),
            alpha = alpha,
        )
    }
}

private fun DrawScope.drawChips(
    cut: CutFilm,
    measurer: TextMeasurer,
    style: TextStyle,
    colors: CapColors,
) {
    val model = cut.model
    val axis = cut.axis
    val fold = cut.motion.fold
    val progress = cut.motion.progress
    val going = if (progress < 1.0) cut.motion.marksBefore else emptyList()
    val top = (cut.ruler + LaneHeight + ChipGap).toPx()
    val height = cut.chip.toPx()
    var free = Float.NEGATIVE_INFINITY
    val drawn = ArrayList<CutFilm.Chip>()
    for (seam in (model.seams + going).sortedBy { it.removed.start }) {
        val alpha =
            when {
                seam in going -> 1 - progress
                fold.isLeaving(seam.removed) -> progress
                else -> 1.0
            }.toFloat()
        val open = fold.place(seam.removed.start, progress)
        val shut = fold.place(seam.removed.end, progress)
        val centre = axis.position((open + shut) / 2).toFloat()
        val chosen = (model.selection as? EditorModel.Selection.Cut)?.removed == seam.removed
        val text: TextLayoutResult =
            measurer.measure(CapFormat.length(seam.removed.duration), style)
        val width = text.size.width + 34.dp.toPx()
        if (centre + width < 0 || centre - width > size.width) continue
        val fits = besideEdge(centre, width, cut.chipOffset(seam, width)) > free
        val wide = if (fits) width else height
        val left = besideEdge(centre, wide, cut.chipOffset(seam, wide))
        if (!fits && !chosen && left < free) continue
        free = left + wide + 4.dp.toPx()
        if (seam !in going) drawn += CutFilm.Chip(seam, left, left + wide)
        drawRoundRect(
            if (chosen) Color.White else colors.thumb,
            Offset(left, top),
            Size(wide, height),
            CornerRadius(height / 2),
            alpha = alpha,
        )
        val ink = if (chosen) colors.viewer else Color.White
        val mark = 5.dp.toPx()
        val middle = Offset(left + if (fits) 14.dp.toPx() else wide / 2, top + height / 2)
        val stroke = 1.75.dp.toPx()
        drawLine(ink, middle - Offset(mark, 0f), middle + Offset(mark, 0f), stroke, alpha = alpha)
        drawLine(ink, middle - Offset(0f, mark), middle + Offset(0f, mark), stroke, alpha = alpha)
        if (fits) {
            drawText(
                text,
                ink,
                Offset(left + 23.dp.toPx(), top + (height - text.size.height) / 2),
                alpha = alpha,
            )
        }
    }
    cut.chips = drawn
}

/**
 * Where a chip for the cut at [centre] starts, [offset] from it. It is whole while its cut is on
 * screen, and leaves with it.
 */
private fun DrawScope.besideEdge(centre: Float, wide: Float, offset: Float): Float {
    val inside = centre.coerceIn(0f, size.width)
    return (inside + offset).coerceIn(0f, maxOf(0f, size.width - wide)) + centre - inside
}

/** What a screen reader finds on the film: the parts, their ends and what was removed. */
@Composable
private fun Marks(cut: CutFilm) {
    val model = cut.model
    val density = LocalDensity.current
    val timeline = model.timeline
    val starts = timeline.outputStarts
    val axis = cut.axis
    fun dp(px: Double) = with(density) { px.toFloat().toDp() }
    Box(Modifier.fillMaxSize(), contentAlignment = AbsoluteAlignment.TopLeft) {
        timeline.clips.forEachIndexed { index, clip ->
            val left = axis.position(starts[index]).coerceIn(0.0, cut.width)
            val right = axis.position(starts[index] + clip.duration).coerceIn(0.0, cut.width)
            if (right <= left) return@forEachIndexed
            val label =
                stringResource(
                    R.string.remote_edit_part_label,
                    index + 1,
                    timeline.clips.size,
                    CapFormat.length(clip.duration),
                )
            val chosen = selectedPart(model) == index
            Box(
                Modifier.absoluteOffset(dp(left), cut.ruler)
                    .width(dp(right - left))
                    .height(LaneHeight)
                    .semantics {
                        contentDescription = label
                        role = Role.Button
                        selected = chosen
                        onClick {
                            model.select(index)
                            true
                        }
                    }
            )
        }
        model.activePart?.let { part ->
            val clip = timeline.clips[part]
            for (edge in TrimEdge.entries) {
                val atStart = edge == TrimEdge.START
                val time = if (atStart) clip.start else clip.end
                val at = axis.position(starts[part] + if (atStart) 0.0 else clip.duration)
                val name =
                    stringResource(
                        if (atStart) R.string.editor_trim_start else R.string.editor_trim_end
                    )
                Box(
                    Modifier.absoluteOffset(
                            dp(at.coerceIn(0.0, cut.width)) - CapTheme.touchTarget / 2,
                            cut.ruler,
                        )
                        .size(CapTheme.touchTarget, LaneHeight)
                        .semantics {
                            contentDescription = name
                            stateDescription = seconds(time)
                            progressBarRangeInfo =
                                ProgressBarRangeInfo(
                                    time.toFloat(),
                                    0f..timeline.sourceDuration.toFloat(),
                                )
                            setProgress { target ->
                                if (!target.isFinite()) return@setProgress false
                                model.trimTo(part, edge, target.toDouble())
                                true
                            }
                        }
                )
            }
        }
        model.seams.forEach { seam ->
            val at = axis.position(seam.output)
            if (at < 0 || at > cut.width) return@forEach
            val name =
                stringResource(
                    R.string.remote_edit_removed_label,
                    CapFormat.length(seam.removed.duration),
                )
            val target = cut.px(CapTheme.touchTarget)
            Box(
                Modifier.absoluteOffset(
                        dp(at + cut.chipOffset(seam, target)),
                        cut.height - CapTheme.touchTarget,
                    )
                    .size(CapTheme.touchTarget)
                    .semantics {
                        contentDescription = name
                        role = Role.Button
                        onClick {
                            model.select(seam)
                            true
                        }
                    }
            )
        }
    }
}

private const val MINIMUM_FLING = 160f

/** What a screen reader says for a time. */
internal fun seconds(time: Double): String =
    String.format(java.util.Locale.ROOT, "%.3f seconds", time)
