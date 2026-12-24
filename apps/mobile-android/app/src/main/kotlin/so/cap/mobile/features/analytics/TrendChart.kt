package so.cap.mobile.features.analytics

import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.animate
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.focusable
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.MotionDurationScale
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.PathEffect
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.clipRect
import androidx.compose.ui.graphics.lerp
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.input.pointer.AwaitPointerEventScope
import androidx.compose.ui.input.pointer.PointerInputChange
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.ProgressBarRangeInfo
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.progressBarRangeInfo
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.setProgress
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.text.drawText
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.dp
import kotlin.math.abs
import kotlin.math.roundToInt
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import so.cap.kit.AnalyticsRange
import so.cap.kit.CapFormat
import so.cap.kit.TrendAxis
import so.cap.kit.TrendLabels
import so.cap.kit.nearestIndex
import so.cap.mobile.designsystem.CapColors
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.drawCapHand
import so.cap.mobile.designsystem.monospacedDigit

internal class TrendFrame(
    val scene: TrendScene,
    val dates: List<TextLayoutResult>,
    val labelled: List<Int>,
    val gutter: Float,
    val footer: Float,
) {
    val scale: Int? = scene.axis.top.takeIf { scene.trend.largest > 0 }

    fun hasTimesOf(other: TrendFrame): Boolean =
        scene.range == other.scene.range && scene.times.contentEquals(other.scene.times)
}

internal enum class HandCue {
    Step,
    Settle,
}

@Stable
internal class TrendChartState(private val scope: CoroutineScope) {
    var held by mutableIntStateOf(-1)
        private set

    var hand by mutableFloatStateOf(0f)
        private set

    val presence = Animatable(0f)
    val shape = TrendShape()

    var progress by mutableFloatStateOf(1f)
        private set

    var zoom by mutableFloatStateOf(1f)
        private set

    var breath by mutableFloatStateOf(1f)
        private set

    var frame: TrendFrame? = null
        private set

    var previous: TrendFrame? = null
        private set

    private var isPinned = false
    private var morph: Job? = null
    private var settling: Job? = null

    val settled: Float
        get() = progress.coerceIn(0f, 1f)

    fun show(next: TrendFrame) {
        val last = frame
        if (next === last) return
        if (next.scene === last?.scene) {
            frame = next
            previous = null
            return
        }
        release()
        previous = last
        frame = next
        shape.retarget(next.scene)
        morph?.cancel()
        settling?.cancel()
        if (last == null) return
        progress = 0f
        morph = scope.launch {
            val pinched = zoom
            animate(0f, 1f, animationSpec = CapMotion.smooth()) { value, _ ->
                progress = value
                zoom = pinched + (1f - pinched) * value.coerceIn(0f, 1f)
            }
            previous = null
            zoom = 1f
        }
    }

    suspend fun breathe(isWaiting: Boolean) {
        if (!isWaiting) {
            if (breath < 1f)
                animate(breath, 1f, 0f, CapMotion.fade()) { value, _ -> breath = value }
            return
        }
        delay(QUICK_MILLIS)
        if (currentCoroutineContext()[MotionDurationScale]?.scaleFactor == 0f) return
        animate(1f, CapMotion.SHIMMER_DIM_ALPHA, 0f, CapMotion.shimmer) { value, _ ->
            breath = value
        }
    }

    // The hand stands on a day, never between two, so it, the dot and the number always say
    // the same thing. Each day keeps its grip until the finger is clearly past it.
    fun follow(position: Float): Boolean {
        val positions = frame?.scene?.positions ?: return false
        return hold(gripped(position, held, positions))
    }

    fun hold(index: Int): Boolean {
        val scene = frame?.scene ?: return false
        if (scene.isAwaited || index == held || index !in scene.positions.indices) return false
        hand = scene.positions[index]
        if (held < 0) scope.launch { presence.animateTo(1f, CapMotion.snappy()) }
        held = index
        return true
    }

    fun toggle(position: Float): Boolean {
        val index = nearestIndex(frame?.scene?.positions ?: return false, position)
        if (isPinned && index == held) {
            release()
            return false
        }
        isPinned = true
        return hold(index)
    }

    fun release() {
        if (held < 0) return
        held = -1
        isPinned = false
        scope.launch { presence.animateTo(0f, CapMotion.snappy()) }
    }

    fun pinch(scale: Float) {
        zoom = 1f + (scale - 1f) * PINCH_GIVE
    }

    fun settlePinch() {
        if (morph?.isActive == true) return
        settling?.cancel()
        settling = scope.launch {
            animate(zoom, 1f, animationSpec = CapMotion.snappy()) { value, _ -> zoom = value }
        }
    }

    private companion object {
        const val PINCH_GIVE = 0.45f
        const val QUICK_MILLIS = 300L
    }
}

private const val GRIP = 0.58f

internal fun gripped(position: Float, held: Int, positions: FloatArray): Int {
    val nearest = nearestIndex(positions, position)
    if (held !in positions.indices || abs(nearest - held) != 1) return nearest
    val step = abs(positions[nearest] - positions[held])
    return if (abs(position - positions[held]) < step * GRIP) held else nearest
}

@Composable
internal fun rememberTrendChartState(): TrendChartState {
    val scope = rememberCoroutineScope()
    return remember { TrendChartState(scope) }
}

@Composable
internal fun TrendChart(
    scene: TrendScene,
    state: TrendChartState,
    format: TrendFormat,
    label: String,
    summary: String,
    onCue: (HandCue) -> Unit,
    onZoom: (Int) -> Boolean,
    modifier: Modifier = Modifier,
    scales: List<TrendAxis> = listOf(scene.axis),
    isWaiting: Boolean = false,
) {
    val colors = CapTheme.colors
    val cue by rememberUpdatedState(onCue)
    val changeRange by rememberUpdatedState(onZoom)
    val density = LocalDensity.current
    val measurer = rememberTextMeasurer(cacheSize = 0)
    val style = CapType.label.monospacedDigit().copy(color = colors.onCanvasSecondary)
    val points = scene.trend.points
    LaunchedEffect(state, isWaiting) { state.breathe(isWaiting) }
    BoxWithConstraints(
        modifier
            .semantics {
                contentDescription = label
                val point = points.getOrNull(state.held)
                stateDescription =
                    if (point == null) summary
                    else
                        listOf(
                                format.number(point.value) +
                                    " " +
                                    format.caption(
                                        scene.metric,
                                        point.value,
                                        format.moment(scene.range, point),
                                    ),
                                format.detail(
                                    scene.range,
                                    scene.trend,
                                    scene.window.total,
                                    state.held,
                                ),
                            )
                            .filter { it.isNotEmpty() }
                            .joinToString(". ")
                if (points.size > 1 && !scene.isAwaited) {
                    progressBarRangeInfo =
                        ProgressBarRangeInfo(
                            (if (state.held < 0) points.lastIndex else state.held).toFloat(),
                            0f..points.lastIndex.toFloat(),
                            steps = points.size - 2,
                        )
                    setProgress { target ->
                        if (!target.isFinite()) return@setProgress false
                        state.hold(target.roundToInt().coerceIn(points.indices))
                    }
                }
            }
            .onKeyEvent { event ->
                val step =
                    when (event.key) {
                        Key.DirectionLeft -> -1
                        Key.DirectionRight -> 1
                        else -> return@onKeyEvent false
                    }
                if (event.type == KeyEventType.KeyDown && points.isNotEmpty()) {
                    val from = if (state.held < 0) points.size else state.held
                    state.hold((from + step).coerceIn(points.indices))
                }
                true
            }
            .focusable()
    ) {
        val width = constraints.maxWidth.toFloat()
        val frame =
            remember(scene, scales, width, density, style, format) {
                fun measure(text: String) = measurer.measure(text, style, maxLines = 1)
                with(density) {
                    val gutter =
                        scales
                            .flatMap { listOf(it.top, it.middle) }
                            .maxOf { measure(CapFormat.count(it)).size.width } + 10.dp.toPx()
                    val left = Inset.toPx()
                    val plot = width - left * 2 - gutter
                    val texts = points.map { format.axis(scene.trend, scene.range, it) }
                    val sizes = arrayOfNulls<TextLayoutResult>(texts.size)
                    fun date(index: Int) =
                        sizes[index] ?: measure(texts[index]).also { sizes[index] = it }
                    val shown =
                        TrendLabels.fitting(
                            if (scene.isAwaited && scene.range == AnalyticsRange.LIFETIME) {
                                emptyList()
                            } else TrendLabels.candidates(scene.trend, scene.range, format.zone),
                            positions = { left + plot * scene.positions[it] },
                            widths = { date(it).size.width.toFloat() },
                            gap = DateGap.toPx(),
                            available = width,
                        )
                    TrendFrame(
                        scene = scene,
                        dates = shown.map(::date),
                        labelled = shown,
                        gutter = gutter,
                        footer = Scale.toPx() + measure("0").size.height,
                    )
                }
            }
        SideEffect { state.show(frame) }
        val brushes =
            remember(density, style) {
                TrendInk(density) { measurer.measure(CapFormat.count(it), style, maxLines = 1) }
            }
        Canvas(
            Modifier.fillMaxSize().pointerInput(state) {
                fun position(x: Float): Float {
                    val left = Inset.toPx()
                    return (x - left) / (size.width - left * 2 - (state.frame?.gutter ?: 0f))
                }
                awaitEachGesture {
                    trackTouch(
                        onHold = { x -> if (state.follow(position(x))) cue(HandCue.Step) },
                        onTap = { x -> if (state.toggle(position(x))) cue(HandCue.Step) },
                        onRelease = state::release,
                        onPinch = { scale ->
                            state.release()
                            val step = if (scale > PINCH_IN) -1 else if (scale < PINCH_OUT) 1 else 0
                            val hasChanged = step != 0 && changeRange(step)
                            if (hasChanged) cue(HandCue.Settle) else state.pinch(scale)
                            hasChanged
                        },
                        onPinchEnd = state::settlePinch,
                    )
                }
            }
        ) {
            drawTrend(state, colors, brushes)
        }
    }
}

private val Inset = 7.dp
private val Scale = 20.dp
private val HandHead = 26.dp
private val DateGap = 12.dp
private const val PINCH_IN = 1.4f
private const val PINCH_OUT = 0.7f
private const val HOLD_MILLIS = 160L

private enum class Touch {
    Waiting,
    Holding,
    Pinching,
    Spent,
}

private suspend fun AwaitPointerEventScope.trackTouch(
    onHold: (Float) -> Unit,
    onTap: (Float) -> Unit,
    onRelease: () -> Unit,
    onPinch: (Float) -> Boolean,
    onPinchEnd: () -> Unit,
) {
    val down = awaitFirstDown(requireUnconsumed = false)
    val slop = viewConfiguration.touchSlop
    var touch = Touch.Waiting
    var spread = 0f
    var waited = 0L
    fun spread(changes: List<PointerInputChange>) =
        (changes[0].position - changes[1].position).getDistance().coerceAtLeast(1f)
    try {
        while (true) {
            val event =
                if (touch == Touch.Waiting) {
                    withTimeoutOrNull((HOLD_MILLIS - waited).coerceAtLeast(1)) {
                        awaitPointerEvent()
                    }
                } else awaitPointerEvent()
            if (event == null) {
                touch = Touch.Holding
                onHold(currentEvent.changes.first().position.x)
                continue
            }
            waited = event.changes.first().uptimeMillis - down.uptimeMillis
            val pressed = event.changes.filter { it.pressed }
            if (pressed.size >= 2 && (touch == Touch.Waiting || touch == Touch.Holding)) {
                touch = Touch.Pinching
                spread = spread(pressed)
            }
            if (touch == Touch.Waiting) {
                val change = event.changes.first()
                if (change.isConsumed) return
                if (pressed.isEmpty()) {
                    change.consume()
                    onTap(change.position.x)
                    return
                }
                val moved = change.position - down.position
                if (abs(moved.y) > slop && abs(moved.y) >= abs(moved.x)) return
                if (abs(moved.x) <= slop) continue
                touch = Touch.Holding
            }
            event.changes.forEach { it.consume() }
            if (pressed.isEmpty()) return
            when {
                touch == Touch.Holding -> onHold(pressed.first().position.x)
                touch == Touch.Pinching && pressed.size >= 2 ->
                    if (onPinch(spread(pressed) / spread)) touch = Touch.Spent
                touch == Touch.Pinching -> touch = Touch.Spent
            }
        }
    } finally {
        if (touch == Touch.Holding) onRelease()
        if (touch == Touch.Pinching || touch == Touch.Spent) onPinchEnd()
    }
}

private class TrendInk(density: Density, private val measure: (Int) -> TextLayoutResult) {
    private val counts = mutableMapOf<Int, TextLayoutResult>()
    val line = Path()
    val rest = Path()
    val stroke: Stroke
    val dashed: Stroke
    var drawnProgress = Float.NaN
    var drawnZoom = Float.NaN
    var drawnFrame: TrendFrame? = null
    var drawnSize = Size.Unspecified

    fun count(value: Int): TextLayoutResult {
        if (counts.size > 64) counts.clear()
        return counts.getOrPut(value) { measure(value) }
    }

    init {
        with(density) {
            val width = 2.5.dp.toPx()
            stroke = Stroke(width, cap = StrokeCap.Round, join = StrokeJoin.Round)
            dashed =
                Stroke(
                    width,
                    cap = StrokeCap.Round,
                    join = StrokeJoin.Round,
                    pathEffect =
                        PathEffect.dashPathEffect(floatArrayOf(0.5.dp.toPx(), 5.5.dp.toPx())),
                )
        }
    }
}

private fun DrawScope.drawTrend(state: TrendChartState, colors: CapColors, ink: TrendInk) {
    val progress = state.progress
    val zoom = state.zoom
    val frame = state.frame ?: return
    val previous = state.previous
    val settled = state.settled
    val oldGutter = previous?.gutter ?: frame.gutter
    val gutter = oldGutter + (frame.gutter - oldGutter) * settled
    val left = Inset.toPx()
    val plot = size.width - left * 2 - gutter
    val top = HandHead.toPx()
    val bottom = size.height - frame.footer - 2.dp.toPx()
    val height = bottom - top
    val shape = state.shape
    val scene = frame.scene
    val points = scene.trend.points

    if (
        ink.drawnProgress != progress ||
            ink.drawnZoom != zoom ||
            ink.drawnFrame !== frame ||
            ink.drawnSize != size
    ) {
        shape.advance(progress, zoom)
        ink.drawnProgress = progress
        ink.drawnZoom = zoom
        ink.drawnFrame = frame
        ink.drawnSize = size
        ink.line.rewind()
        ink.rest.rewind()
        var isDown = false
        var isResting = false
        for (index in 0 until TrendShape.SAMPLES) {
            val position = index / (TrendShape.SAMPLES - 1f)
            val value = shape.heights[index]
            if (value.isNaN()) {
                isDown = false
                continue
            }
            val x = left + plot * position
            val y = bottom - height * value
            val rests = position < shape.sureFrom - 1e-3f || position > shape.sureTo + 1e-3f
            if (rests != isResting && isDown) {
                (if (isResting) ink.rest else ink.line).lineTo(x, y)
                isDown = false
            }
            isResting = rests
            val path = if (isResting) ink.rest else ink.line
            if (isDown) path.lineTo(x, y) else path.moveTo(x, y)
            isDown = true
        }
    }

    val keepsTime = previous != null && frame.hasTimesOf(previous)
    val fresh = if (previous == null || keepsTime) 1f else ((settled - HANDOVER) / HANDOVER).part()
    val stale = if (previous == null || keepsTime) 0f else (1f - settled / HANDOVER).part()
    val right = size.width - gutter
    val hairline = 1.dp.toPx()
    if (
        frame.scale != null ||
            previous?.scale != null ||
            scene.isAwaited ||
            previous?.scene?.isAwaited == true
    ) {
        fun part(of: TrendFrame) = if (of.scale != null || of.scene.isAwaited) 1f else 0f
        val shown = part(frame) + (part(previous ?: frame) - part(frame)) * (1f - settled)
        val centre = top + height / 2
        for (y in listOf(top, centre)) {
            drawLine(colors.hairline, Offset(0f, y), Offset(right, y), hairline, alpha = shown)
        }
        fun drawScale(scale: Int?, alpha: Float) {
            if (scale == null) return
            drawScale(ink.count(scale), top, alpha)
            drawScale(ink.count(scale / 2), centre, alpha)
        }
        // Only ever the round numbers of one line or the other, never a count between them.
        if (previous == null || previous.scale == frame.scale) drawScale(frame.scale, 1f)
        else {
            drawScale(previous.scale, 1f - ((settled - 0.1f) / 0.3f).part())
            drawScale(frame.scale, ((settled - 0.25f) / 0.3f).part())
        }
    }

    val ruler = bottom + 4.dp.toPx()
    drawLine(colors.hairline, Offset(0f, bottom), Offset(right, bottom), hairline)
    if (previous != null && !keepsTime) {
        drawTicks(previous, shape::oldPosition, left, plot, ruler, 1f - settled, colors)
    }
    drawTicks(
        frame,
        shape::position,
        left,
        plot,
        ruler,
        if (previous == null || keepsTime) 1f else settled,
        colors,
    )
    drawDates(frame, previous?.takeIf { !keepsTime }, shape, left, plot, settled)

    val awaited = if (scene.isAwaited) 1f else 0f
    val wasAwaited = if ((previous ?: frame).scene.isAwaited) 1f else 0f
    val waiting = wasAwaited + (awaited - wasAwaited) * settled
    val tint = lerp(colors.action, colors.mutedControl, waiting)
    val breath = state.breath
    val presence = state.presence.value
    val handX = left + plot * state.hand
    clipRect(left = left - 4.dp.toPx(), right = left + plot + 4.dp.toPx()) {
        if (presence > 0f) {
            clipRect(right = handX) {
                drawPath(ink.line, tint, style = ink.stroke)
                drawPath(ink.rest, tint, style = ink.dashed)
            }
            clipRect(left = handX) {
                val dim = dimmed(presence)
                drawPath(ink.line, tint, alpha = dim, style = ink.stroke)
                drawPath(ink.rest, tint, alpha = dim, style = ink.dashed)
            }
        } else {
            drawPath(ink.line, tint, alpha = breath, style = ink.stroke)
            drawPath(ink.rest, tint, alpha = breath, style = ink.dashed)
        }
    }

    if (previous != null && !keepsTime) {
        drawPoints(
            previous,
            shape,
            shape::oldPosition,
            left,
            plot,
            bottom,
            height,
            stale,
            handX,
            0f,
            colors,
        )
    }
    drawPoints(
        frame,
        shape,
        shape::position,
        left,
        plot,
        bottom,
        height,
        fresh,
        handX,
        presence,
        colors,
    )

    if (presence > 0f) {
        val value = scene.heights.getOrNull(state.held) ?: shape.heightAt(state.hand)
        val y = bottom - height * if (value.isNaN()) 0f else value
        val tip = ruler + 9.dp.toPx()
        drawCapHand(
            tip = Offset(handX, tip),
            length = tip * (0.92f + 0.08f * presence),
            color = colors.playhead.copy(alpha = presence.part()),
        )
        drawCircle(colors.canvas, 8.dp.toPx() * presence, Offset(handX, y))
        drawCircle(colors.action, 5.5.dp.toPx() * presence, Offset(handX, y))
    }
}

private const val HANDOVER = 0.3f

private fun Float.part(): Float = coerceIn(0f, 1f)

private fun dimmed(presence: Float): Float = 1f - 0.68f * presence.part()

private fun DrawScope.drawPoints(
    frame: TrendFrame,
    shape: TrendShape,
    place: (Double) -> Float,
    left: Float,
    plot: Float,
    bottom: Float,
    height: Float,
    size: Float,
    handX: Float,
    presence: Float,
    colors: CapColors,
) {
    val scene = frame.scene
    val points = scene.trend.points
    if (size <= 0f || scene.isAwaited) return
    val showsEvery = points.size <= 8 && scene.trend.largest > 0
    for (index in points.indices) {
        val isAlone = scene.isAlone(index)
        if (!isAlone && !showsEvery) continue
        val position = place(scene.times[index])
        val x = left + plot * position
        if (x < left - 1f || x > left + plot + 1f) continue
        val drawn = if (isAlone) Float.NaN else shape.heightAt(position)
        val y = bottom - height * if (drawn.isNaN()) scene.heights[index] else drawn
        val dim = if (presence > 0f && x > handX) dimmed(presence) else 1f
        val radius = (if (isAlone) 5.dp else 3.5.dp).toPx() * size
        if (!isAlone) drawCircle(colors.canvas, radius + 1.5.dp.toPx() * size, Offset(x, y))
        drawCircle(colors.action, radius, Offset(x, y), alpha = dim)
    }
}

private fun DrawScope.drawScale(text: TextLayoutResult, y: Float, alpha: Float) {
    if (alpha <= 0f) return
    drawText(
        text,
        topLeft = Offset(size.width - text.size.width, y - text.size.height / 2f),
        alpha = alpha,
    )
}

private fun DrawScope.drawTicks(
    frame: TrendFrame,
    place: (Double) -> Float,
    left: Float,
    plot: Float,
    top: Float,
    alpha: Float,
    colors: CapColors,
) {
    val short = 5.dp.toPx()
    val long = 9.dp.toPx()
    val width = 1.dp.toPx()
    val times = frame.scene.times
    if (frame.scene.isAwaited && frame.scene.range == AnalyticsRange.LIFETIME) return
    val isCrowded = plot / times.size < 6.dp.toPx()
    for (index in times.indices) {
        val position = place(times[index])
        if (position < -0.001f || position > 1.001f) continue
        val x = left + plot * position
        val isLabelled = index in frame.labelled
        if (isCrowded && !isLabelled) continue
        drawLine(
            if (isLabelled) colors.onCanvasSecondary else colors.mutedControl,
            Offset(x, top),
            Offset(x, top + if (isLabelled) long else short),
            width,
            alpha = alpha.coerceIn(0f, 1f),
        )
    }
}

private class PlacedDate(val text: TextLayoutResult, val start: Float, val alpha: Float) {
    val end: Float
        get() = start + text.size.width

    fun roomTo(other: PlacedDate): Float = maxOf(other.start - end, start - other.end)
}

// The dates of both ranges at once, so the axis is never bare: a new date shows as soon as it has
// room, and an old one stays until a new one needs its place or its day has left the chart.
private fun DrawScope.drawDates(
    frame: TrendFrame,
    previous: TrendFrame?,
    shape: TrendShape,
    left: Float,
    plot: Float,
    settled: Float,
) {
    if (previous == null) {
        placedDates(frame, shape::position, left, plot, 1f).forEach { draw(it, it.alpha) }
        return
    }
    val isNarrowing =
        frame.scene.run { end - start } < previous.scene.run { end - start } && shape.travels
    val arrived = (settled / 0.2f).part()
    val gone = if (isNarrowing) (settled - 0.6f) / 0.25f else (settled - 0.15f) / 0.3f
    val dates = placedDates(frame, shape::position, left, plot, arrived)
    for (old in placedDates(previous, shape::oldPosition, left, plot, 1f - gone.part())) {
        var alpha = old.alpha
        for (date in dates) {
            val clear = (old.roomTo(date) / DateGap.toPx()).part()
            alpha *= 1f - date.alpha * (1f - clear)
        }
        draw(old, alpha)
    }
    dates.forEach { draw(it, it.alpha) }
}

private fun DrawScope.draw(date: PlacedDate, alpha: Float) {
    if (alpha <= 0f) return
    drawText(
        date.text,
        topLeft = Offset(date.start, size.height - date.text.size.height),
        alpha = alpha,
    )
}

// A date travels with its day. While the days are close together only every second, fourth or
// eighth is named, counted from the last, and the others join as soon as there is room.
private fun DrawScope.placedDates(
    frame: TrendFrame,
    place: (Double) -> Float,
    left: Float,
    plot: Float,
    alpha: Float,
): List<PlacedDate> {
    val last = frame.dates.lastIndex
    if (alpha <= 0f || last < 0) return emptyList()
    val positions = FloatArray(last + 1) { place(frame.scene.times[frame.labelled[it]]) }
    val starts =
        FloatArray(last + 1) {
            TrendLabels.place(
                left + plot * positions[it],
                frame.dates[it].size.width.toFloat(),
                size.width,
            )
        }
    fun clear(step: Int): Float {
        var room = Float.POSITIVE_INFINITY
        var end = Float.NEGATIVE_INFINITY
        for (index in (last % step)..last step step) {
            if (positions[index] !in -0.001f..1.001f) continue
            room = minOf(room, starts[index] - end)
            end = starts[index] + frame.dates[index].size.width
        }
        return (room / DateGap.toPx() * 1.01f).part()
    }
    return positions.indices.mapNotNull { index ->
        val outside = maxOf(-positions[index], positions[index] - 1f, 0f)
        val near = (1f - outside * 12f).part()
        if (near <= 0f) return@mapNotNull null
        val fromLast = last - index
        val room = if (fromLast == 0) 1f else clear(fromLast.takeLowestOneBit())
        PlacedDate(frame.dates[index], starts[index], alpha * near * room * room)
    }
}
