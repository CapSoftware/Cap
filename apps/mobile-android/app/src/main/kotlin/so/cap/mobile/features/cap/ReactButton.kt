package so.cap.mobile.features.cap

import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.FastOutSlowInEasing
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.tween
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.waitForUpOrCancellation
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.dropShadow
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.TransformOrigin
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.shadow.Shadow
import androidx.compose.ui.input.pointer.PointerEventTimeoutCancellationException
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.boundsInRoot
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.layout.positionOnScreen
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.CustomAccessibilityAction
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.customActions
import androidx.compose.ui.semantics.onClick
import androidx.compose.ui.semantics.onLongClick
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.DpOffset
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntRect
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Popup
import androidx.compose.ui.window.PopupPositionProvider
import androidx.compose.ui.window.PopupProperties
import kotlinx.coroutines.launch
import so.cap.kit.Reactions
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.rememberCapHaptics

@Stable
private class FanState {
    var open by mutableStateOf(false)
    var held by mutableStateOf(false)
    var hovered by mutableIntStateOf(-1)
    var left = 0f
    var cell = 0f
    var bottom = 0f
    var top = 0f

    fun at(screen: Offset, reach: Float): Int {
        if (cell <= 0f || screen.y > bottom || screen.y < top - reach) return -1
        return ((screen.x - left) / cell).toInt().takeIf {
            screen.x >= left && it in Reactions.emojis.indices
        } ?: -1
    }
}

@Composable
internal fun ReactButton(
    model: CapDetailModel,
    player: CapPlayer?,
    modifier: Modifier = Modifier,
) {
    val colors = CapTheme.colors
    val haptics = rememberCapHaptics()
    val scope = rememberCoroutineScope()
    val fan = remember { FanState() }
    val press = remember { Animatable(1f) }
    val regrow = remember { Animatable(1f) }
    val favourite = model.favouriteReaction
    val label = stringResource(R.string.reaction_label, favourite)
    val hint = stringResource(R.string.reaction_hint)
    val more = stringResource(R.string.reaction_more)
    val others = Reactions.emojis.filter { it != favourite }
    val otherLabels = others.map { stringResource(R.string.reaction_label, it) }
    val react by
        rememberUpdatedState<(String) -> Unit> { emoji ->
            fan.open = false
            fan.hovered = -1
            haptics.confirm()
            model.react(emoji, player?.currentTime ?: 0.0)
            scope.launch {
                regrow.snapTo(0f)
                regrow.animateTo(1f, tween(REGROW_MILLIS, REGROW_AFTER, FastOutSlowInEasing))
            }
        }
    var onScreen by remember { mutableStateOf(Offset.Zero) }
    Box(
        modifier
            .size(CapTheme.touchTarget)
            .onGloballyPositioned {
                onScreen = it.positionOnScreen()
                model.flights.origin = it.boundsInRoot().center
            }
            .graphicsLayer {
                scaleX = press.value
                scaleY = press.value
            }
            .background(colors.panel, CircleShape)
            .pointerInput(model) {
                awaitEachGesture {
                    val down = awaitFirstDown()
                    down.consume()
                    scope.launch { press.animateTo(0.86f, CapMotion.snappy()) }
                    val lifted =
                        try {
                            withTimeout(viewConfiguration.longPressTimeoutMillis) {
                                waitForUpOrCancellation() ?: Unit
                            }
                        } catch (_: PointerEventTimeoutCancellationException) {
                            null
                        }
                    if (lifted == null) {
                        haptics.detent()
                        fan.held = true
                        fan.open = true
                        var travelled = false
                        while (true) {
                            val change = awaitPointerEvent().changes.first { it.id == down.id }
                            change.consume()
                            val next = fan.at(onScreen + change.position, REACH.toPx())
                            if (next != fan.hovered) {
                                if (next >= 0) haptics.tick()
                                fan.hovered = next
                            }
                            if (next >= 0) travelled = true
                            if (!change.pressed) break
                        }
                        fan.held = false
                        val chosen = Reactions.emojis.getOrNull(fan.hovered)
                        fan.hovered = -1
                        if (chosen != null) react(chosen) else if (travelled) fan.open = false
                    } else if (lifted != Unit) {
                        react(model.favouriteReaction)
                    }
                    scope.launch { press.animateTo(1f, CapMotion.bouncy()) }
                }
            }
            .clearAndSetSemantics {
                contentDescription = label
                role = Role.Button
                onClick(hint) {
                    react(favourite)
                    true
                }
                onLongClick(more) {
                    fan.open = true
                    true
                }
                customActions = others.mapIndexed { index, emoji ->
                    CustomAccessibilityAction(otherLabels[index]) {
                        react(emoji)
                        true
                    }
                }
            },
        contentAlignment = Alignment.Center,
    ) {
        Text(
            favourite,
            modifier =
                Modifier.graphicsLayer {
                    scaleX = regrow.value
                    scaleY = regrow.value
                },
            fontSize = with(LocalDensity.current) { 22.dp.toSp() },
        )
        if (fan.open) ReactionFan(fan) { react(it) }
    }
}

@Composable
private fun ReactionFan(fan: FanState, onChoose: (String) -> Unit) {
    val colors = CapTheme.colors
    val density = LocalDensity.current
    val gap = with(density) { 10.dp.roundToPx() }
    val margin = with(density) { 12.dp.roundToPx() }
    val position =
        remember(gap, margin) {
            object : PopupPositionProvider {
                override fun calculatePosition(
                    anchorBounds: IntRect,
                    windowSize: IntSize,
                    layoutDirection: LayoutDirection,
                    popupContentSize: IntSize,
                ) =
                    IntOffset(
                        (anchorBounds.center.x - popupContentSize.width / 2).coerceIn(
                            margin,
                            maxOf(margin, windowSize.width - popupContentSize.width - margin),
                        ),
                        (anchorBounds.top - popupContentSize.height - gap).coerceAtLeast(margin),
                    )
            }
        }
    val grow = remember { Animatable(0f) }
    LaunchedEffect(Unit) { grow.animateTo(1f, CapMotion.bouncy()) }
    Popup(
        popupPositionProvider = position,
        onDismissRequest = { fan.open = false },
        properties = PopupProperties(focusable = !fan.held, clippingEnabled = false),
    ) {
        Row(
            Modifier.graphicsLayer {
                    alpha = (grow.value * 2f).coerceIn(0f, 1f)
                    val scale = 0.6f + 0.4f * grow.value
                    scaleX = scale
                    scaleY = scale
                    transformOrigin = TransformOrigin(0.9f, 1f)
                }
                .dropShadow(
                    CircleShape,
                    Shadow(
                        radius = 28.dp,
                        color = Color.Black,
                        offset = DpOffset(0.dp, 10.dp),
                        alpha = 0.18f,
                    ),
                )
                .background(if (CapTheme.isDark) colors.panel else colors.canvas, CircleShape)
                .border(1.dp, colors.onCanvas.copy(alpha = 0.06f), CircleShape)
                .padding(horizontal = FAN_PADDING, vertical = 4.dp)
                .onGloballyPositioned {
                    val at = it.positionOnScreen()
                    fan.left = at.x
                    fan.top = at.y
                    fan.bottom = at.y + it.size.height + gap
                    fan.cell = it.size.width / Reactions.emojis.size.toFloat()
                }
        ) {
            Reactions.emojis.forEachIndexed { index, emoji ->
                val label = stringResource(R.string.reaction_label, emoji)
                val lift by
                    animateFloatAsState(
                        if (fan.hovered == index) 1f else 0f,
                        CapMotion.snappy(),
                    )
                val interactions = remember { MutableInteractionSource() }
                Box(
                    Modifier.size(CapTheme.touchTarget)
                        .graphicsLayer {
                            val stagger = (grow.value * 1.8f - index * 0.12f).coerceIn(0f, 1.1f)
                            val scale = stagger * (1f + 0.45f * lift)
                            scaleX = scale
                            scaleY = scale
                            translationY = -18.dp.toPx() * lift + 14.dp.toPx() * (1 - stagger)
                            transformOrigin = TransformOrigin(0.5f, 1f)
                        }
                        .clickable(interactions, indication = null) { onChoose(emoji) }
                        .semantics {
                            contentDescription = label
                            role = Role.Button
                        },
                    contentAlignment = Alignment.Center,
                ) {
                    Text(
                        emoji,
                        modifier = Modifier.clearAndSetSemantics {},
                        fontSize = with(density) { 27.dp.toSp() },
                    )
                }
            }
        }
    }
}

private val FAN_PADDING = 6.dp
private val REACH = 72.dp
private const val REGROW_MILLIS = 220
private const val REGROW_AFTER = 120
