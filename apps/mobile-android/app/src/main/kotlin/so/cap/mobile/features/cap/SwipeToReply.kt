package so.cap.mobile.features.cap

import androidx.compose.animation.core.Animatable
import androidx.compose.foundation.background
import androidx.compose.foundation.gestures.Orientation
import androidx.compose.foundation.gestures.draggable
import androidx.compose.foundation.gestures.rememberDraggableState
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.Icon
import androidx.compose.runtime.Composable
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.launch
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.rememberCapHaptics

@Composable
internal fun SwipeToReply(
    enabled: Boolean,
    onReply: () -> Unit,
    content: @Composable () -> Unit,
) {
    val haptics = rememberCapHaptics()
    val scope = rememberCoroutineScope()
    val threshold = with(LocalDensity.current) { THRESHOLD.toPx() }
    val rtl = LocalLayoutDirection.current == LayoutDirection.Rtl
    var pulled by remember { mutableFloatStateOf(0f) }
    val shown = remember { Animatable(0f) }
    val pulling by remember { derivedStateOf { shown.value > 0f } }
    val drag = rememberDraggableState { delta ->
        val before = pulled
        pulled = (pulled + if (rtl) -delta else delta).coerceAtLeast(0f)
        if ((before < threshold) != (pulled < threshold)) haptics.detent()
        scope.launch { shown.snapTo(resisted(pulled, threshold)) }
    }
    Box(
        Modifier.draggable(
            drag,
            Orientation.Horizontal,
            enabled = enabled,
            onDragStopped = {
                if (pulled >= threshold) onReply()
                pulled = 0f
                shown.animateTo(0f, CapMotion.smooth())
            },
        )
    ) {
        if (pulling) ReplyBadge(threshold, Modifier.align(Alignment.CenterStart)) { shown.value }
        Box(Modifier.graphicsLayer { translationX = if (rtl) -shown.value else shown.value }) {
            content()
        }
    }
}

@Composable
private fun ReplyBadge(threshold: Float, modifier: Modifier, pulled: () -> Float) {
    Box(
        modifier
            .padding(start = 16.dp)
            .graphicsLayer {
                val near = (pulled() / threshold).coerceIn(0f, 1f)
                alpha = near
                val scale = 0.5f + 0.5f * near
                scaleX = scale
                scaleY = scale
            }
            .size(32.dp)
            .background(CapTheme.colors.action, CircleShape),
        contentAlignment = Alignment.Center,
    ) {
        Icon(
            painterResource(CapIcons.Reply),
            null,
            tint = CapTheme.colors.onAction,
            modifier = Modifier.size(18.dp),
        )
    }
}

private fun resisted(pulled: Float, threshold: Float): Float =
    if (pulled <= threshold) pulled else threshold + (pulled - threshold) * 0.25f

private val THRESHOLD = 56.dp
