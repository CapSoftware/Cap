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
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.PathEffect
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.clipRect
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
import kotlin.math.pow
import kotlin.math.roundToInt
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch
import so.cap.kit.CapFormat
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
    val top: TextLayoutResult?,
    val middle: TextLayoutResult?,
    val dates: List<TextLayoutResult>,
    val dateStarts: List<Float>,
    val labelled: Set<Int>,
    val gutter: Float,
    val footer: Float,
)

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

    var frame: TrendFrame? = null
        private set

    var previous: TrendFrame? = null
        private set

    private var isPinned = false
    private var morph: Job? = null
    private var settling: Job? = null
    private var travel: Job? = null

    fun show(next: TrendFrame) {
        if (next === frame) return
        val isSameScene = next.scene === frame?.scene
        previous = frame.takeUnless { isSameScene }
        frame = next
        if (isSameScene) return
        release()
        shape.retarget(next.scene)
        progress = 0f
        morph?.cancel()
        settling?.cancel()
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

    // The hand stays under the finger, so it never points at one day while the number says
    // another. Each point draws it in, which is what makes a step feel like one.
    fun follow(position: Float): Boolean {
        val positions = frame?.scene?.positions ?: return false
        val index = nearestIndex(positions, position)
        if (index < 0) return false
        travel?.cancel()
        hand = drawnIn(position, index, positions)
        return arrive(index)
    }

    fun hold(index: Int): Boolean {
        val target = frame?.scene?.positions?.getOrNull(index) ?: return false
        if (index == held) return false
        travel?.cancel()
        if (held < 0) hand = target
        else
            travel = scope.launch {
                animate(hand, target, 0f, CapMotion.snappy()) { value, _ -> hand = value }
            }
        return arrive(index)
    }

    private fun arrive(index: Int): Boolean {
        if (index == held) return false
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
    }
}

internal fun drawnIn(position: Float, index: Int, positions: FloatArray): Float {
    val point = positions[index]
    val neighbour =
        positions.getOrNull(if (position < point) index - 1 else index + 1) ?: return point
    val step = abs(neighbour - point)
    val away = (position - point) / step
    return point + step * away * (2 * away).pow(4)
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
) {
    val colors = CapTheme.colors
    val cue by rememberUpdatedState(onCue)
    val changeRange by rememberUpdatedState(onZoom)
    val density = LocalDensity.current
    val measurer = rememberTextMeasurer(cacheSize = 0)
    val style = CapType.label.monospacedDigit().copy(color = colors.onCanvasSecondary)
    val points = scene.trend.points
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
                                format.detail(scene.trend, state.held),
                            )
                            .filter { it.isNotEmpty() }
                            .joinToString(". ")
                if (points.size > 1) {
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
            remember(scene, width, density, style, format) {
                fun measure(text: String) = measurer.measure(text, style, maxLines = 1)
                with(density) {
                    val hasScale = scene.trend.largest > 0
                    val top = if (hasScale) measure(CapFormat.count(scene.axis.top)) else null
                    val middle = if (hasScale) measure(CapFormat.count(scene.axis.middle)) else null
                    val gutter =
                        maxOf(top?.size?.width ?: 0, middle?.size?.width ?: 0) + 10.dp.toPx()
                    val left = Inset.toPx()
                    val plot = width - left * 2 - gutter
                    val texts = points.map { format.axis(scene.trend, scene.range, it) }
                    val sizes = arrayOfNulls<TextLayoutResult>(texts.size)
                    fun date(index: Int) =
                        sizes[index] ?: measure(texts[index]).also { sizes[index] = it }
                    val shown =
                        TrendLabels.fitting(
                            TrendLabels.candidates(scene.trend, scene.range, format.zone),
                            positions = { left + plot * scene.positions[it] },
                            widths = { date(it).size.width.toFloat() },
                            gap = 12.dp.toPx(),
                            available = width,
                        )
                    TrendFrame(
                        scene = scene,
                        top = top,
                        middle = middle,
                        dates = shown.map(::date),
                        dateStarts =
                            shown.map {
                                TrendLabels.place(
                                    left + plot * scene.positions[it],
                                    date(it).size.width.toFloat(),
                                    width,
                                )
                            },
                        labelled = shown.toSet(),
                        gutter = gutter,
                        footer = Scale.toPx() + measure("0").size.height,
                    )
                }
            }
        SideEffect { state.show(frame) }
        val brushes = remember(density) { TrendInk(density) }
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

private class TrendInk(density: Density) {
    val line = Path()
    val rest = Path()
    val stroke: Stroke
    val dashed: Stroke
    var drawnProgress = Float.NaN
    var drawnZoom = Float.NaN
    var drawnFrame: TrendFrame? = null
    var drawnSize = Size.Unspecified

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
    val settled = progress.coerceIn(0f, 1f)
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
        val finished =
            if (points.size > 1 && points.last().isUnfinished) {
                shape.position(scene.times[points.lastIndex - 1])
            } else 2f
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
            if (!isResting && position > finished) {
                isResting = true
                if (isDown) {
                    ink.line.lineTo(x, y)
                    isDown = false
                }
            }
            val path = if (isResting) ink.rest else ink.line
            if (isDown) path.lineTo(x, y) else path.moveTo(x, y)
            isDown = true
        }
    }

    val fresh = if (previous == null) 1f else ((settled - 0.4f) / 0.6f).coerceIn(0f, 1f)
    val stale = (1f - settled / 0.4f).coerceIn(0f, 1f)
    val right = size.width - gutter
    val hairline = 1.dp.toPx()
    if (frame.top != null || previous?.top != null) {
        val shown = if (frame.top != null) 1f else 1f - settled
        drawLine(colors.hairline, Offset(0f, top), Offset(right, top), hairline, alpha = shown)
        val centre = top + height / 2
        drawLine(
            colors.hairline,
            Offset(0f, centre),
            Offset(right, centre),
            hairline,
            alpha = shown,
        )
        drawScale(frame, top, centre, fresh)
        if (previous != null) drawScale(previous, top, centre, stale)
    }

    val ruler = bottom + 4.dp.toPx()
    drawLine(colors.hairline, Offset(0f, bottom), Offset(right, bottom), hairline)
    if (previous != null) drawTicks(previous, shape, left, plot, ruler, 1f - settled, colors)
    drawTicks(frame, shape, left, plot, ruler, if (previous == null) 1f else settled, colors)
    drawDates(frame, fresh)
    if (previous != null) drawDates(previous, stale)

    val presence = state.presence.value
    val handX = left + plot * state.hand
    clipRect(left = left - 4.dp.toPx(), right = left + plot + 4.dp.toPx()) {
        if (presence > 0f) {
            clipRect(right = handX) {
                drawPath(ink.line, colors.action, style = ink.stroke)
                drawPath(ink.rest, colors.action, style = ink.dashed)
            }
            clipRect(left = handX) {
                val dim = 1f - 0.68f * presence.coerceIn(0f, 1f)
                drawPath(ink.line, colors.action, alpha = dim, style = ink.stroke)
                drawPath(ink.rest, colors.action, alpha = dim, style = ink.dashed)
            }
        } else {
            drawPath(ink.line, colors.action, style = ink.stroke)
            drawPath(ink.rest, colors.action, style = ink.dashed)
        }
    }

    val showsEvery = points.size <= 8 && scene.trend.largest > 0
    for (index in points.indices) {
        val isAlone = scene.isAlone(index)
        if (!isAlone && !showsEvery) continue
        val position = shape.position(scene.times[index])
        val x = left + plot * position
        if (x < left - 1f || x > left + plot + 1f) continue
        val drawn = if (isAlone) Float.NaN else shape.heightAt(position)
        val y = bottom - height * if (drawn.isNaN()) scene.heights[index] else drawn
        val dim = if (presence > 0f && x > handX) 1f - 0.68f * presence.coerceIn(0f, 1f) else 1f
        val radius = (if (isAlone) 5.dp else 3.5.dp).toPx() * fresh
        if (isAlone) {
            drawCircle(colors.action, radius, Offset(x, y), alpha = dim)
        } else {
            drawCircle(colors.canvas, radius + 1.5.dp.toPx() * fresh, Offset(x, y))
            drawCircle(colors.action, radius, Offset(x, y), alpha = dim)
        }
    }

    if (presence > 0f) {
        val value = shape.heightAt(state.hand)
        val held = if (value.isNaN()) 0f else value
        val y = bottom - height * held
        val tip = ruler + 9.dp.toPx()
        drawCapHand(
            tip = Offset(handX, tip),
            length = tip * (0.92f + 0.08f * presence),
            color = colors.playhead.copy(alpha = presence.coerceIn(0f, 1f)),
        )
        drawCircle(colors.canvas, 8.dp.toPx() * presence, Offset(handX, y))
        drawCircle(colors.action, 5.5.dp.toPx() * presence, Offset(handX, y))
    }
}

private fun DrawScope.drawScale(frame: TrendFrame, top: Float, centre: Float, alpha: Float) {
    if (alpha <= 0f) return
    frame.top?.let {
        drawText(
            it,
            topLeft = Offset(size.width - it.size.width, top - it.size.height / 2f),
            alpha = alpha,
        )
    }
    frame.middle?.let {
        drawText(
            it,
            topLeft = Offset(size.width - it.size.width, centre - it.size.height / 2f),
            alpha = alpha,
        )
    }
}

private fun DrawScope.drawTicks(
    frame: TrendFrame,
    shape: TrendShape,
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
    val isCrowded = plot / times.size < 6.dp.toPx()
    for (index in times.indices) {
        val position = shape.position(times[index])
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

private fun DrawScope.drawDates(frame: TrendFrame, alpha: Float) {
    if (alpha <= 0f) return
    for (index in frame.dates.indices) {
        val text = frame.dates[index]
        drawText(
            text,
            topLeft = Offset(frame.dateStarts[index], size.height - text.size.height),
            alpha = alpha,
        )
    }
}
