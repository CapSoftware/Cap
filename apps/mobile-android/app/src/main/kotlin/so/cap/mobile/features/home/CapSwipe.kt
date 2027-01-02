package so.cap.mobile.features.home

import androidx.compose.animation.core.Animatable
import androidx.compose.foundation.gestures.Orientation
import androidx.compose.foundation.gestures.draggable
import androidx.compose.foundation.gestures.rememberDraggableState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.size
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.unit.dp
import kotlin.math.abs
import kotlinx.coroutines.launch
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.rememberCapHaptics

@Composable
internal fun CapSwipe(
    onCopy: () -> Unit,
    onDelete: (() -> Unit)?,
    enabled: Boolean,
    modifier: Modifier = Modifier,
    content: @Composable () -> Unit,
) {
    val offset = remember { Animatable(0f) }
    var width by remember { mutableIntStateOf(0) }
    var armed by remember { mutableStateOf(false) }
    val scope = rememberCoroutineScope()
    val haptics = rememberCapHaptics()
    val commit = with(LocalDensity.current) { COMMIT.toPx() }
    val drag = rememberDraggableState { delta ->
        val wanted = offset.value + delta
        val refused = wanted < 0f && onDelete == null
        val next = offset.value + if (refused || abs(wanted) > commit * 1.4f) delta / 4 else delta
        val passes = abs(next) >= commit && !(next < 0f && onDelete == null)
        if (passes != armed) {
            armed = passes
            haptics.detent()
        }
        scope.launch { offset.snapTo(next) }
    }
    Box(
        modifier
            .onSizeChanged { width = it.width }
            .draggable(
                state = drag,
                orientation = Orientation.Horizontal,
                enabled = enabled,
                onDragStopped = { velocity ->
                    val copies = armed && offset.value > 0f
                    val deletes = armed && offset.value < 0f && onDelete != null
                    armed = false
                    if (deletes) {
                        offset.animateTo(-width.toFloat(), CapMotion.snappy(), velocity)
                        onDelete()
                    } else {
                        if (copies) onCopy()
                        offset.animateTo(0f, CapMotion.snappy(), velocity)
                    }
                },
            )
    ) {
        val shown = remember { { offset.value } }
        SwipeHint(
            text = stringResource(R.string.cap_action_copy_link),
            icon = CapIcons.Link,
            color = CapTheme.colors.link,
            armed = armed,
            modifier =
                Modifier.align(Alignment.CenterStart).graphicsLayer {
                    alpha = (shown() / commit).coerceIn(0f, 1f)
                },
        )
        SwipeHint(
            text = stringResource(R.string.cap_action_delete),
            icon = CapIcons.Delete,
            color = CapTheme.colors.onCanvas,
            armed = armed,
            modifier =
                Modifier.align(Alignment.CenterEnd).graphicsLayer {
                    alpha = (-shown() / commit).coerceIn(0f, 1f)
                },
        )
        val canvas = CapTheme.colors.canvas
        Box(
            Modifier.graphicsLayer { translationX = shown() }
                .drawBehind { if (shown() != 0f) drawRect(canvas) }
        ) {
            content()
        }
    }
}

@Composable
private fun SwipeHint(
    text: String,
    icon: Int,
    color: Color,
    armed: Boolean,
    modifier: Modifier,
) {
    val tint = if (armed) color else CapTheme.colors.onCanvasSecondary
    Row(
        modifier.clearAndSetSemantics {},
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Icon(painterResource(icon), contentDescription = null, Modifier.size(22.dp), tint = tint)
        Text(text, color = tint, style = CapType.control)
    }
}

private val COMMIT = 104.dp
