package so.cap.mobile.designsystem

import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.focusable
import androidx.compose.foundation.gestures.Orientation
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.gestures.draggable
import androidx.compose.foundation.gestures.rememberDraggableState
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsDraggedAsState
import androidx.compose.foundation.interaction.collectIsFocusedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.lerp
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.semantics.ProgressBarRangeInfo
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.disabled
import androidx.compose.ui.semantics.progressBarRangeInfo
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.setProgress
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp
import kotlin.math.abs
import kotlin.math.roundToInt

@Composable
fun CapSlider(
    label: String,
    value: Float,
    onValueChange: (Float) -> Unit,
    modifier: Modifier = Modifier,
    range: ClosedFloatingPointRange<Float> = 0f..1f,
    step: Float = 0f,
    valueText: String = value.roundToInt().toString(),
    showsLabel: Boolean = true,
    enabled: Boolean = true,
    onValueChangeFinished: () -> Unit = {},
) {
    val scale = remember(range, step) { SliderScale(range, step) }
    val colors = CapTheme.colors
    val haptics = rememberCapHaptics()
    val interactions = remember { MutableInteractionSource() }
    val dragged by interactions.collectIsDraggedAsState()
    val focused by interactions.collectIsFocusedAsState()
    val change by rememberUpdatedState(onValueChange)
    val finish by rememberUpdatedState(onValueChangeFinished)
    val latest by rememberUpdatedState(value)
    var width by remember { mutableFloatStateOf(0f) }
    var held by remember { mutableFloatStateOf(0f) }
    val rightToLeft = LocalLayoutDirection.current == LayoutDirection.Rtl
    val shown = remember { Animatable(scale.fraction(value)) }
    val grip by animateFloatAsState(if (dragged) 1f else 0f, CapMotion.snappy())
    val thumbTravelInset = with(LocalDensity.current) { THUMB_RADIUS.toPx() }

    LaunchedEffect(value, scale) {
        val target = scale.fraction(value)
        if (dragged) shown.snapTo(target) else shown.animateTo(target, CapMotion.snappy())
    }

    fun set(next: Float) {
        val snapped = scale.snap(next)
        if (snapped == latest) return
        val atEnd = snapped == range.start || snapped == range.endInclusive
        if (atEnd) haptics.detent() else if (scale.feelsSteps) haptics.tick()
        change(snapped)
    }

    val travel = (width - thumbTravelInset * 2).coerceAtLeast(1f)
    Column(
        modifier
            .semantics(mergeDescendants = true) {
                contentDescription = label
                progressBarRangeInfo =
                    ProgressBarRangeInfo(value.coerceIn(range), range, scale.semanticSteps)
                stateDescription = valueText
                if (!enabled) disabled()
                setProgress { target ->
                    if (!enabled) return@setProgress false
                    set(target)
                    finish()
                    true
                }
            }
            .pointerInput(scale, enabled, rightToLeft) {
                if (!enabled) return@pointerInput
                detectTapGestures { offset ->
                    val x = if (rightToLeft) size.width - offset.x else offset.x
                    val usable = (size.width - thumbTravelInset * 2).coerceAtLeast(1f)
                    set(scale.value((x - thumbTravelInset) / usable))
                    finish()
                }
            }
            .draggable(
                state =
                    rememberDraggableState { delta ->
                        held = (held + (if (rightToLeft) -delta else delta) / travel)
                        set(scale.value(held))
                    },
                orientation = Orientation.Horizontal,
                enabled = enabled,
                interactionSource = interactions,
                onDragStarted = { held = scale.fraction(latest) },
                onDragStopped = { finish() },
            )
            .onKeyEvent { event ->
                val direction =
                    when (event.key) {
                        Key.DirectionRight -> if (rightToLeft) -1 else 1
                        Key.DirectionLeft -> if (rightToLeft) 1 else -1
                        else -> 0
                    }
                if (direction == 0 || !enabled) return@onKeyEvent false
                if (event.type == KeyEventType.KeyDown) set(latest + direction * scale.keyStep)
                else finish()
                true
            }
            .focusable(enabled, interactions)
    ) {
        if (showsLabel) {
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(12.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text(
                    text = label,
                    modifier = Modifier.weight(1f),
                    color = colors.onCanvas,
                    style = CapType.control,
                )
                Text(
                    text = valueText,
                    color = colors.onCanvasSecondary,
                    style = CapType.bodyText.monospacedDigit(),
                )
            }
        }
        Canvas(Modifier.fillMaxWidth().height(CapTheme.touchTarget)) {
            width = size.width
            val radius = THUMB_RADIUS.toPx()
            val usable = size.width - radius * 2
            val at = radius + usable * (if (rightToLeft) 1f - shown.value else shown.value)
            val middle = size.height / 2
            val track = (TRACK_HEIGHT + TRACK_GROWTH * grip).toPx()
            val corner = CornerRadius(track / 2)
            val alpha = if (enabled) 1f else 0.45f
            val knob =
                if (enabled || !colors.isDark) Color.White
                else lerp(colors.canvas, Color.White, 0.6f)
            val top = middle - track / 2
            drawRoundRect(
                colors.quietFill,
                Offset(0f, top),
                Size(size.width, track),
                corner,
                alpha = alpha,
            )
            val zero = scale.zeroFraction
            val origin = if (zero == 0f) 0f else radius + usable * zero
            val from = if (rightToLeft) size.width - origin else origin
            drawRoundRect(
                colors.action,
                Offset(minOf(from, at), top),
                Size(abs(at - from), track),
                corner,
                alpha = alpha,
            )
            val thumb = radius - 2.dp.toPx() * grip
            drawCircle(
                colors.onCanvas.copy(alpha = if (colors.isDark) 0f else 0.12f),
                thumb + 1.dp.toPx(),
                Offset(at, middle + 1.dp.toPx()),
                alpha = alpha,
            )
            drawCircle(knob, thumb, Offset(at, middle))
            if (!colors.isDark) {
                drawCircle(
                    colors.hairline,
                    thumb,
                    Offset(at, middle),
                    style = Stroke(1.dp.toPx()),
                )
            }
            if (focused) {
                drawCircle(
                    colors.focus,
                    radius + CapTheme.focusGap.toPx(),
                    Offset(at, middle),
                    style = Stroke(CapTheme.focusStroke.toPx()),
                )
            }
        }
    }
}

private class SliderScale(
    private val range: ClosedFloatingPointRange<Float>,
    private val step: Float,
) {
    private val span = (range.endInclusive - range.start).coerceAtLeast(Float.MIN_VALUE)
    private val stops = if (step > 0f) (span / step).roundToInt() else 0
    val feelsSteps = stops in 1..60
    val semanticSteps = (stops - 1).coerceAtLeast(0)
    val keyStep = if (step > 0f) step else span / 20

    // A scale with a middle, such as -100 to 100, fills outwards from zero.
    val zeroFraction = if (range.start < 0f && range.endInclusive > 0f) fraction(0f) else 0f

    fun fraction(value: Float): Float = ((value - range.start) / span).coerceIn(0f, 1f)

    fun value(fraction: Float): Float = range.start + span * fraction.coerceIn(0f, 1f)

    fun snap(value: Float): Float {
        val bounded = value.coerceIn(range)
        if (step <= 0f) return bounded
        return (range.start + ((bounded - range.start) / step).roundToInt() * step).coerceIn(range)
    }
}

private val THUMB_RADIUS = 12.dp
private val TRACK_HEIGHT = 6.dp
private val TRACK_GROWTH = 2.dp
