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
import androidx.compose.runtime.Stable
import androidx.compose.runtime.State
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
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

/** The one comment under a finger, and how far it has been pulled. */
@Stable
internal class PulledComment {
    private var id: String? by mutableStateOf(null)
    private var threadId: String? by mutableStateOf(null)
    private var shift: State<Float>? by mutableStateOf(null)

    fun pull(id: String, threadId: String, shift: State<Float>) {
        this.id = id
        this.threadId = threadId
        this.shift = shift
    }

    fun shift(id: String): Float = shift?.value?.takeIf { this.id == id } ?: 0f

    fun threadShift(threadId: String): Float =
        shift?.value?.takeIf { this.threadId == threadId } ?: 0f
}

@Composable
internal fun SwipeToReply(
    enabled: Boolean,
    onPull: (State<Float>) -> Unit,
    onReply: () -> Unit,
    content: @Composable () -> Unit,
) {
    val haptics = rememberCapHaptics()
    val scope = rememberCoroutineScope()
    val threshold = with(LocalDensity.current) { THRESHOLD.toPx() }
    var pulled by remember { mutableFloatStateOf(0f) }
    val shown = remember { Animatable(0f) }
    val pulling by remember { derivedStateOf { shown.value > 0f } }
    val drag = rememberDraggableState { delta ->
        val before = pulled
        pulled = (pulled + delta).coerceAtLeast(0f)
        if ((before < threshold) != (pulled < threshold)) haptics.detent()
        scope.launch { shown.snapTo(resisted(pulled, threshold)) }
    }
    Box(
        Modifier.draggable(
            drag,
            Orientation.Horizontal,
            enabled = enabled,
            onDragStarted = { onPull(shown.asState()) },
            reverseDirection = LocalLayoutDirection.current == LayoutDirection.Rtl,
            onDragStopped = {
                if (pulled >= threshold) onReply()
                pulled = 0f
                shown.animateTo(0f, CapMotion.smooth())
            },
        )
    ) {
        if (pulling) ReplyBadge(threshold, Modifier.align(Alignment.CenterStart)) { shown.value }
        Box(Modifier.pulledBy { shown.value }) { content() }
    }
}

@Composable
internal fun Modifier.pulledBy(shift: () -> Float): Modifier {
    val ahead = if (LocalLayoutDirection.current == LayoutDirection.Rtl) -1f else 1f
    return graphicsLayer { translationX = shift() * ahead }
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
