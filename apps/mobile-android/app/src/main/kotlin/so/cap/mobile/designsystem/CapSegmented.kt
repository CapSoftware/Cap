package so.cap.mobile.designsystem

import androidx.compose.animation.core.Animatable
import androidx.compose.foundation.background
import androidx.compose.foundation.gestures.Orientation
import androidx.compose.foundation.gestures.draggable
import androidx.compose.foundation.gestures.rememberDraggableState
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicText
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.lerp
import androidx.compose.ui.layout.Layout
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp
import kotlin.math.abs
import kotlin.math.roundToInt
import kotlinx.coroutines.launch

/**
 * With [position] the caller moves the thumb, 0 at the first option, for a choice that also follows
 * a swipe elsewhere on the screen.
 */
@Composable
fun <T> CapSegmented(
    options: List<T>,
    selected: T,
    onSelect: (T) -> Unit,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
    role: Role = Role.Tab,
    position: (() -> Float)? = null,
    optionEnabled: (T) -> Boolean = { true },
    optionModifier: (T) -> Modifier = { Modifier },
    label: @Composable (T) -> String = { it.toString() },
) {
    val selectedIndex = options.indexOf(selected).coerceAtLeast(0)
    val own = remember { Animatable(selectedIndex.toFloat()) }
    val at = position ?: { own.value }
    var dragging by remember { mutableStateOf(false) }
    var stacked by remember { mutableStateOf(false) }
    var segment by remember { mutableFloatStateOf(1f) }
    val haptics = rememberCapHaptics()
    val scope = rememberCoroutineScope()
    val currentSelect by rememberUpdatedState(onSelect)
    val rightToLeft = LocalLayoutDirection.current == LayoutDirection.Rtl
    val colors = CapTheme.colors

    LaunchedEffect(selectedIndex, dragging) {
        if (!dragging) own.animateTo(selectedIndex.toFloat(), CapMotion.snappy())
    }

    val drag = rememberDraggableState { delta ->
        val step = (if (rightToLeft) -delta else delta) / segment
        val before = own.value.roundToInt()
        val next = (own.value + step).coerceIn(0f, options.lastIndex.toFloat())
        if (next.roundToInt() != before) haptics.detent()
        scope.launch { own.snapTo(next) }
    }

    Layout(
        modifier =
            modifier
                .fillMaxWidth()
                .background(colors.panel, RoundedCornerShape(TRACK_RADIUS))
                .draggable(
                    state = drag,
                    orientation = Orientation.Horizontal,
                    enabled = enabled && position == null && !stacked && options.size > 1,
                    onDragStarted = { dragging = true },
                    onDragStopped = {
                        val landed = own.value.roundToInt().coerceIn(options.indices)
                        val option = options[landed]
                        if (landed != selectedIndex && optionEnabled(option)) currentSelect(option)
                        dragging = false
                    },
                )
                .drawBehind {
                    val count = options.size.coerceAtLeast(1)
                    val place = at()
                    val inset = TRACK_INSET.toPx()
                    val travel = (if (stacked) size.height else size.width) - inset * 2
                    val length = travel / count
                    val along =
                        inset + (if (rightToLeft && !stacked) count - 1 - place else place) * length
                    val thumb =
                        if (stacked) Size(size.width - inset * 2, length)
                        else Size(length, size.height - inset * 2)
                    val origin = if (stacked) Offset(inset, along) else Offset(along, inset)
                    val radius = CornerRadius(THUMB_RADIUS.toPx())
                    if (!colors.isDark) {
                        drawRoundRect(
                            colors.onCanvas.copy(alpha = 0.07f),
                            origin + Offset(0f, 1.dp.toPx()),
                            thumb,
                            radius,
                        )
                    }
                    drawRoundRect(colors.thumb, origin, thumb, radius)
                }
                .selectableGroup(),
        content = {
            options.forEachIndexed { index, option ->
                val text = label(option)
                Box(
                    modifier =
                        optionModifier(option)
                            .defaultMinSize(minHeight = CapTheme.touchTarget)
                            .selectable(
                                selected = index == selectedIndex,
                                interactionSource = remember { MutableInteractionSource() },
                                indication = null,
                                enabled = enabled && optionEnabled(option),
                                role = role,
                                onClick = {
                                    if (index != selectedIndex) {
                                        haptics.detent()
                                        currentSelect(option)
                                    }
                                },
                            )
                            .padding(horizontal = 6.dp, vertical = 10.dp),
                    contentAlignment = Alignment.Center,
                ) {
                    BasicText(
                        text = text,
                        style =
                            CapType.secondary.copy(
                                fontWeight = CapType.control.fontWeight,
                                textAlign = TextAlign.Center,
                            ),
                        color = {
                            val near = 1f - abs(at() - index).coerceIn(0f, 1f)
                            lerp(colors.onCanvasSecondary, colors.onCanvas, near)
                        },
                    )
                }
            }
        },
    ) { measurables, constraints ->
        if (measurables.isEmpty()) return@Layout layout(constraints.minWidth, 0) {}
        val share = constraints.maxWidth / measurables.size
        val tooNarrow = measurables.any { it.maxIntrinsicWidth(constraints.maxHeight) > share }
        stacked = tooNarrow
        segment = share.toFloat().coerceAtLeast(1f)
        val width = if (tooNarrow) constraints.maxWidth else share
        val height = measurables.maxOf { it.minIntrinsicHeight(width) }
        val placeables = measurables.map {
            it.measure(Constraints.fixed(width, height))
        }
        layout(
            constraints.maxWidth,
            if (tooNarrow) height * placeables.size else height,
        ) {
            placeables.forEachIndexed { index, placeable ->
                if (tooNarrow) placeable.placeRelative(0, index * height)
                else placeable.placeRelative(index * share, 0)
            }
        }
    }
}

private val TRACK_INSET = 4.dp
private val TRACK_RADIUS = 14.dp
private val THUMB_RADIUS = 10.dp
