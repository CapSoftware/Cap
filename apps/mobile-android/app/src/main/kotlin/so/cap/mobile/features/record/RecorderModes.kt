package so.cap.mobile.features.record

import androidx.compose.animation.core.Animatable
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectHorizontalDragGestures
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicText
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.lerp
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.input.pointer.util.VelocityTracker
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.unit.dp
import kotlin.math.abs
import kotlin.math.roundToInt
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.launch
import so.cap.mobile.designsystem.CapHaptics
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.rememberCapHaptics

/** Where the mode switch stands. It moves with a finger anywhere on the screen, then lands. */
@Stable
internal class ModeSwipe(start: Int, private val scope: CoroutineScope) {
    private val moving = Animatable(start.toFloat())

    val position: Float
        get() = moving.value

    fun drag(by: Float, last: Int) {
        val next = moving.value + by
        val held = next.coerceIn(0f, last.toFloat())
        val given = moving.value + if (next == held) by else by * .25f
        scope.launch { moving.snapTo(given.coerceIn(-.18f, last + .18f)) }
    }

    fun land(on: Int, velocity: Float = 0f) {
        scope.launch { moving.animateTo(on.toFloat(), CapMotion.snappy(), velocity) }
    }
}

@Composable
internal fun rememberModeSwipe(selected: Int): ModeSwipe {
    val scope = rememberCoroutineScope()
    val swipe = remember(scope) { ModeSwipe(selected, scope) }
    LaunchedEffect(swipe, selected) { swipe.land(selected) }
    return swipe
}

@Composable
internal fun Modifier.swipesModes(
    swipe: ModeSwipe,
    selected: Int,
    count: Int,
    enabled: Boolean,
    onSelect: (Int) -> Unit,
): Modifier {
    val haptics = rememberCapHaptics()
    val current by rememberUpdatedState(selected)
    val select by rememberUpdatedState(onSelect)
    return pointerInput(enabled, count) {
        if (!enabled) return@pointerInput
        val step = size.width * .5f
        val tracker = VelocityTracker()
        var nearest = current
        detectHorizontalDragGestures(
            onDragStart = {
                tracker.resetTracking()
                nearest = current
            },
            onDragCancel = { swipe.land(current) },
            onDragEnd = {
                val velocity = -tracker.calculateVelocity().x / step
                val landing = (swipe.position + velocity * .12f).roundToInt()
                val next = landing.coerceIn(maxOf(0, current - 1), minOf(count - 1, current + 1))
                swipe.land(next, velocity)
                if (next != current) {
                    if (next != nearest) haptics.detent()
                    select(next)
                }
            },
            onHorizontalDrag = { change, amount ->
                tracker.addPosition(change.uptimeMillis, change.position)
                swipe.drag(-amount / step, count - 1)
                val at = swipe.position.roundToInt().coerceIn(0, count - 1)
                if (at != nearest) {
                    nearest = at
                    haptics.detent()
                }
            },
        )
    }
}

@Composable
internal fun ModeSwitch(
    modes: List<RecorderDialMode>,
    selected: Int,
    swipe: ModeSwipe,
    onSelect: (Int) -> Unit,
    modifier: Modifier = Modifier,
) {
    val colors = CapTheme.colors
    val haptics = rememberCapHaptics()
    val style = CapType.control
    val measurer = rememberTextMeasurer()
    BoxWithConstraints(modifier.fillMaxWidth()) {
        val room = (maxWidth - 8.dp) / modes.size - 8.dp
        val density = LocalDensity.current
        val stacked =
            remember(modes, room, density) {
                with(density) {
                    modes.any { measurer.measure(it.label, style).size.width.toDp() > room }
                }
            }
        if (stacked) ModeMenu(modes, selected, onSelect)
        else ModeTabs(modes, selected, swipe, haptics, onSelect)
    }
}

@Composable
private fun ModeTabs(
    modes: List<RecorderDialMode>,
    selected: Int,
    swipe: ModeSwipe,
    haptics: CapHaptics,
    onSelect: (Int) -> Unit,
) {
    val colors = CapTheme.colors
    val thumb = if (CapTheme.isDark) colors.selectedTray else colors.canvas
    val edge = if (CapTheme.isDark) Color.Transparent else colors.hairline
    Row(
        Modifier.fillMaxWidth()
            .background(colors.panel, RoundedCornerShape(16.dp))
            .padding(4.dp)
            .drawBehind {
                val width = size.width / modes.size
                val corner = CornerRadius(12.dp.toPx())
                val at = Offset(swipe.position * width, 0f)
                drawRoundRect(edge, at - Offset(0f, -1.dp.toPx()), Size(width, size.height), corner)
                drawRoundRect(thumb, at, Size(width, size.height), corner)
            }
            .selectableGroup()
    ) {
        modes.forEachIndexed { index, mode ->
            Box(
                Modifier.weight(1f)
                    .heightIn(min = CapTheme.touchTarget)
                    .testTag("recorder-dial-label-${mode.id}")
                    .clip(RoundedCornerShape(12.dp))
                    .selectable(
                        index == selected,
                        interactionSource = remember { MutableInteractionSource() },
                        indication = null,
                        enabled = mode.enabled,
                        role = Role.Tab,
                    ) {
                        if (index != selected) {
                            haptics.detent()
                            swipe.land(index)
                            onSelect(index)
                        }
                    }
                    .semantics { contentDescription = mode.title },
                contentAlignment = Alignment.Center,
            ) {
                BasicText(
                    mode.label,
                    style = CapType.control,
                    color = {
                        val near = 1f - abs(swipe.position - index).coerceIn(0f, 1f)
                        lerp(colors.onCanvasSecondary, colors.onCanvas, near)
                    },
                )
            }
        }
    }
}

@Composable
private fun ModeMenu(modes: List<RecorderDialMode>, selected: Int, onSelect: (Int) -> Unit) {
    val colors = CapTheme.colors
    var expanded by remember { mutableStateOf(false) }
    val current = modes[selected]
    Box {
        Row(
            Modifier.fillMaxWidth()
                .clip(RoundedCornerShape(16.dp))
                .background(colors.panel)
                .clickable(role = Role.DropdownList) { expanded = true }
                .heightIn(min = 56.dp)
                .padding(horizontal = 16.dp)
                .semantics { contentDescription = current.title },
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(
                current.label,
                style = CapType.control,
                color = colors.onCanvas,
                modifier = Modifier.weight(1f),
            )
            RecorderIcon(CapIcons.ChevronDown)
        }
        DropdownMenu(
            expanded = expanded,
            onDismissRequest = { expanded = false },
            containerColor = colors.canvas,
        ) {
            modes.forEachIndexed { index, mode ->
                Box(
                    Modifier.fillMaxWidth()
                        .testTag("recorder-dial-label-${mode.id}")
                        .selectable(index == selected, enabled = mode.enabled, role = Role.Tab) {
                            expanded = false
                            if (index != selected) onSelect(index)
                        }
                        .semantics { contentDescription = mode.title }
                        .heightIn(min = 56.dp)
                        .padding(horizontal = 16.dp),
                    contentAlignment = Alignment.CenterStart,
                ) {
                    Text(
                        mode.label,
                        style = CapType.control,
                        color =
                            if (index == selected) colors.onCanvas else colors.onCanvasSecondary,
                    )
                }
            }
        }
    }
}
