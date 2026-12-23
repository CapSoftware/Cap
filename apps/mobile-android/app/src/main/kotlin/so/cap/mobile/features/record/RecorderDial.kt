package so.cap.mobile.features.record

import android.graphics.Paint as NativePaint
import androidx.compose.animation.core.animate
import androidx.compose.animation.core.withInfiniteAnimationFrameMillis
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.layout.Box
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.CacheDrawScope
import androidx.compose.ui.draw.DrawResult
import androidx.compose.ui.draw.drawWithCache
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.drawIntoCanvas
import androidx.compose.ui.graphics.drawscope.rotate
import androidx.compose.ui.graphics.drawscope.scale
import androidx.compose.ui.graphics.nativeCanvas
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.input.pointer.PointerInputChange
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.text.drawText
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.unit.dp
import kotlin.math.abs
import kotlin.math.cos
import kotlin.math.sin
import kotlinx.coroutines.launch
import so.cap.kit.StartDelay
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.rememberCapHaptics

/**
 * Everything the dial draws. It is written by animations and read only while drawing, so a moving
 * hand or a voice never recomposes anything.
 */
@Stable
internal class DialState(delay: Int) {
    var angle by mutableFloatStateOf(StartDelay.degrees(delay.toFloat()))
    var wait by mutableFloatStateOf(1f)
    var hand by mutableFloatStateOf(1f)
    var filled by mutableFloatStateOf(0f)
    var lift by mutableFloatStateOf(0f)
    var heldSeconds by mutableStateOf<Int?>(null)
    var releases by mutableStateOf(0)
}

@Composable
internal fun FollowClock(state: DialState, clock: DialClock) {
    val waiting = clock is DialClock.Resting || clock is DialClock.Counting
    val filling = clock is DialClock.Filling
    LaunchedEffect(state, waiting) {
        animate(state.wait, if (waiting) 1f else 0f, animationSpec = CapMotion.smooth()) { it, _ ->
            state.wait = it
        }
    }
    LaunchedEffect(state, filling) {
        animate(state.hand, if (filling) 0f else 1f, animationSpec = CapMotion.smooth()) { it, _ ->
            state.hand = it
        }
    }
    val fraction = (clock as? DialClock.Filling)?.fraction ?: 0f
    LaunchedEffect(state, fraction) {
        animate(state.filled, fraction, animationSpec = CapMotion.gentle()) { it, _ ->
            state.filled = it
        }
    }
    LaunchedEffect(state, clock, state.releases) {
        when (clock) {
            is DialClock.Filling -> Unit
            is DialClock.Resting ->
                state.settle(StartDelay.degrees(clock.seconds.toFloat())) { value, velocity ->
                    animate(value, 0f, velocity, CapMotion.bouncy()) { it, _ ->
                        state.angle = StartDelay.degrees(clock.seconds.toFloat()) + it
                    }
                }
            is DialClock.Counting -> state.follow { StartDelay.degrees(clock.leftMillis() / 1000f) }
            is DialClock.Running ->
                if (clock.paused) state.angle = clock.degrees() else state.follow(clock::degrees)
        }
    }
}

private fun DialClock.Running.degrees(): Float =
    elapsedMillis() % 60_000 / 1000f * StartDelay.DEGREES_PER_SECOND

private suspend fun DialState.settle(
    target: Float,
    move: suspend (offset: Float, velocity: Float) -> Unit,
) {
    val offset = shortWay(angle - target)
    if (abs(offset) < 0.1f) angle = target else move(offset, 0f)
}

// The clock is always right; only the distance to it is animated, so the hand can catch up with a
// clock that is already moving without ever showing a jump.
private suspend fun DialState.follow(degrees: () -> Float) =
    kotlinx.coroutines.coroutineScope {
        var offset = shortWay(angle - degrees())
        launch {
            animate(offset, 0f, animationSpec = CapMotion.smooth()) { it, _ -> offset = it }
        }
        while (true) withInfiniteAnimationFrameMillis { angle = degrees() + offset }
    }

private fun shortWay(degrees: Float): Float {
    val turned = degrees % 360f
    return when {
        turned > 180f -> turned - 360f
        turned < -180f -> turned + 360f
        else -> turned
    }
}

@Composable
internal fun MinuteDial(
    state: DialState,
    voice: RecorderVoice?,
    adjustable: Boolean,
    minimumDelay: Int,
    onDelay: (Int) -> Unit,
    modifier: Modifier = Modifier,
) {
    val colors = CapTheme.colors
    val haptics = rememberCapHaptics()
    val from by rememberUpdatedState(minimumDelay)
    val choose by rememberUpdatedState(onDelay)
    val held = state.heldSeconds != null
    LaunchedEffect(state, held) {
        animate(state.lift, if (held) 1f else 0f, animationSpec = CapMotion.snappy()) { it, _ ->
            state.lift = it
        }
    }
    val measurer = rememberTextMeasurer()
    val numbers =
        remember(measurer) {
            StartDelay.STOPS.filter { it > 0 }
                .map {
                    it to
                        measurer.measure(
                            it.toString(),
                            CapType.control.copy(fontFeatureSettings = "tnum"),
                        )
                }
        }
    val ink =
        DialInk(
            quiet = colors.onCanvasSecondary.copy(alpha = if (CapTheme.isDark) .34f else .3f),
            major = colors.onCanvasSecondary.copy(alpha = if (CapTheme.isDark) .8f else .72f),
            passed = colors.onCanvas,
            wait = colors.action,
            hand = colors.playhead,
            label = colors.onCanvasSecondary,
        )
    Box(
        modifier
            .testTag("recorder-minute-scale")
            .pointerInput(state, adjustable) {
                if (!adjustable) return@pointerInput
                awaitEachGesture {
                    val down = awaitFirstDown()
                    val centre = Offset(size.width / 2f, size.height / 2f)
                    val reach = size.width * FACE * .88f
                    val at = centre + polar(state.angle, reach)
                    if ((down.position - at).getDistance() > HAND_REACH.toPx())
                        return@awaitEachGesture
                    down.consume()
                    fun degrees(change: PointerInputChange): Float =
                        StartDelay.degreesAt(
                            change.position.x - centre.x,
                            change.position.y - centre.y,
                        )
                    val grip = shortWay(degrees(down) - state.angle)
                    var raw = state.angle
                    state.heldSeconds = StartDelay.seconds(state.angle)
                    haptics.tick()
                    while (true) {
                        val change = awaitPointerEvent().changes.firstOrNull { it.id == down.id }
                        if (change == null || !change.pressed) break
                        change.consume()
                        raw += shortWay(degrees(change) - grip - raw)
                        val shown = StartDelay.pulled(StartDelay.held(raw, from))
                        if (StartDelay.crossed(state.angle, shown)) haptics.detent()
                        else if (StartDelay.seconds(shown) != state.heldSeconds) haptics.tick()
                        state.angle = shown
                        state.heldSeconds = StartDelay.seconds(shown)
                    }
                    val stop = StartDelay.nearest(state.angle, from)
                    state.heldSeconds = null
                    state.releases++
                    choose(stop)
                }
            }
            .drawWithCache { dial(state, voice, ink, numbers) }
    )
}

private class DialInk(
    val quiet: Color,
    val major: Color,
    val passed: Color,
    val wait: Color,
    val hand: Color,
    val label: Color,
)

private val HAND_REACH = 44.dp
private const val FACE = .5f
private const val RIM = .93f
private const val MINOR = .042f
private const val MAJOR = .082f
private const val VOICE = .13f
private const val TICKS = 60

private fun polar(degrees: Float, radius: Float): Offset {
    val radians = Math.toRadians(degrees.toDouble())
    return Offset((sin(radians) * radius).toFloat(), (-cos(radians) * radius).toFloat())
}

private fun CacheDrawScope.dial(
    state: DialState,
    voice: RecorderVoice?,
    ink: DialInk,
    numbers: List<Pair<Int, TextLayoutResult>>,
): DrawResult {
    val radius = size.minDimension * FACE
    val rim = radius * RIM
    val centre = Offset(size.width / 2f, size.height / 2f)
    val directions = FloatArray(TICKS * 2)
    for (index in 0 until TICKS) {
        val way = polar(index * 360f / TICKS, 1f)
        directions[index * 2] = way.x
        directions[index * 2 + 1] = way.y
    }
    val minor = Ticks(TICKS, ink.quiet, 1.25.dp.toPx())
    val major = Ticks(TICKS, ink.major, 2.dp.toPx())
    val passed = Ticks(TICKS, ink.passed, 1.75.dp.toPx())
    val uploaded = Ticks(TICKS, ink.wait, 2.25.dp.toPx())
    val spoken = Ticks(TICKS, ink.passed, 1.75.dp.toPx())
    val groups = arrayOf(minor, major, passed, uploaded, spoken)
    val marker = handPath(radius * .2f)
    val arc = Stroke(3.dp.toPx(), cap = StrokeCap.Round)
    return onDrawBehind {
        groups.forEach(Ticks::clear)
        val angle = state.angle
        val filled = state.filled * TICKS
        val running = 1f - state.wait
        val nearest = angle / 360f * TICKS
        val trail = voice?.trailWhileDrawing()
        for (index in 0 until TICKS) {
            val isMajor = index % 5 == 0
            var length = radius * if (isMajor) MAJOR else MINOR
            var group = if (isMajor) major else minor
            if (index < filled) {
                group = uploaded
                length = radius * MAJOR
            } else if (running > .5f && state.hand > .5f && index <= nearest) {
                group = passed
            }
            if (trail != null && !trail.isStill) {
                val away = abs(index - nearest).let { minOf(it, TICKS - it) }
                val level = trail.at(away * SAMPLES_PER_TICK)
                if (level > 0f) {
                    length += radius * VOICE * level
                    group = spoken
                }
            }
            group.add(
                centre.x + directions[index * 2] * rim,
                centre.y + directions[index * 2 + 1] * rim,
                centre.x + directions[index * 2] * (rim - length),
                centre.y + directions[index * 2 + 1] * (rim - length),
            )
        }
        drawIntoCanvas { canvas -> groups.forEach { it.draw(canvas.nativeCanvas) } }
        if (state.wait > .01f && angle > .5f) {
            drawArc(
                color = ink.wait,
                startAngle = -90f,
                sweepAngle = angle,
                useCenter = false,
                topLeft = Offset(centre.x - rim, centre.y - rim),
                size = Size(rim * 2, rim * 2),
                alpha = state.wait,
                style = arc,
            )
        }
        if (state.lift > .01f) {
            for ((seconds, text) in numbers) {
                val at = centre + polar(StartDelay.degrees(seconds.toFloat()), radius * .7f)
                drawText(
                    text,
                    color = ink.label,
                    topLeft = at - Offset(text.size.width / 2f, text.size.height / 2f),
                    alpha = state.lift,
                )
            }
        }
        if (state.hand > .01f) drawHand(marker, angle, radius, state.lift, state.hand, ink.hand)
    }
}

private const val SAMPLES_PER_TICK = 1.6f

private fun DrawScope.drawHand(
    marker: Path,
    angle: Float,
    radius: Float,
    lift: Float,
    presence: Float,
    color: Color,
) {
    rotate(angle) {
        val tip = Offset(center.x, center.y - radius * 1.02f)
        scale((1f + lift * .16f) * (.6f + .4f * presence), pivot = tip) {
            translate(tip) { drawPath(marker, color, alpha = presence) }
        }
    }
}

private inline fun DrawScope.translate(offset: Offset, block: DrawScope.() -> Unit) {
    drawContext.transform.translate(offset.x, offset.y)
    try {
        block()
    } finally {
        drawContext.transform.translate(-offset.x, -offset.y)
    }
}

/** Cap's time marker: a flat head on the rim, a point, and a needle, standing on the origin. */
private fun handPath(height: Float): Path {
    val unit = height / 72f
    fun x(value: Float) = (value - 14f) * unit
    fun y(value: Float) = value * unit
    return Path().apply {
        moveTo(x(0f), y(5f))
        quadraticTo(x(0f), y(0f), x(5f), y(0f))
        lineTo(x(23f), y(0f))
        quadraticTo(x(28f), y(0f), x(28f), y(5f))
        lineTo(x(28f), y(22f))
        lineTo(x(16f), y(33.3f))
        lineTo(x(16f), y(70f))
        quadraticTo(x(16f), y(72f), x(14f), y(72f))
        quadraticTo(x(12f), y(72f), x(12f), y(70f))
        lineTo(x(12f), y(33.3f))
        lineTo(x(0f), y(22f))
        close()
    }
}

/** One colour of ticks, drawn with a single call. */
private class Ticks(count: Int, color: Color, width: Float) {
    private val lines = FloatArray(count * 4)
    private var used = 0
    private val paint =
        NativePaint(NativePaint.ANTI_ALIAS_FLAG).apply {
            this.color = color.toArgb()
            strokeWidth = width
            strokeCap = NativePaint.Cap.ROUND
            style = NativePaint.Style.STROKE
        }

    fun clear() {
        used = 0
    }

    fun add(startX: Float, startY: Float, endX: Float, endY: Float) {
        lines[used] = startX
        lines[used + 1] = startY
        lines[used + 2] = endX
        lines[used + 3] = endY
        used += 4
    }

    fun draw(canvas: android.graphics.Canvas) {
        if (used > 0) canvas.drawLines(lines, 0, used, paint)
    }
}
