package so.cap.mobile.designsystem

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.scaleIn
import androidx.compose.animation.scaleOut
import androidx.compose.animation.slideInVertically
import androidx.compose.animation.slideOutVertically
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.Orientation
import androidx.compose.foundation.gestures.draggable
import androidx.compose.foundation.gestures.rememberDraggableState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.node.Ref
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import kotlin.math.roundToInt
import kotlinx.coroutines.launch
import so.cap.mobile.R
import so.cap.mobile.app.Toast
import so.cap.mobile.app.ToastCenter

@Composable
fun ToastHost(center: ToastCenter, modifier: Modifier = Modifier) {
    val current by center.current.collectAsState()
    val last = remember { Ref<Toast>() }
    val toast = current ?: last.value
    last.value = toast

    val haptics = rememberCapHaptics()
    LaunchedEffect(current?.id) {
        val shown = current ?: return@LaunchedEffect
        when (shown.style) {
            Toast.Style.Error -> haptics.reject()
            Toast.Style.Success -> haptics.confirm()
            Toast.Style.Info -> haptics.tick()
        }
    }

    AnimatedVisibility(
        visible = current != null,
        modifier =
            modifier
                .windowInsetsPadding(
                    WindowInsets.safeDrawing.only(
                        WindowInsetsSides.Top + WindowInsetsSides.Horizontal
                    )
                )
                .padding(start = 20.dp, top = BELOW_BARS, end = 20.dp),
        enter =
            slideInVertically(CapMotion.bouncy(IntOffset(1, 1))) { -it / 2 } +
                scaleIn(CapMotion.smooth(), initialScale = 0.9f) +
                fadeIn(CapMotion.fade()),
        exit =
            slideOutVertically(CapMotion.snappy(IntOffset(1, 1))) { -it / 2 } +
                scaleOut(CapMotion.snappy(), targetScale = 0.94f) +
                fadeOut(CapMotion.fade()),
    ) {
        if (toast != null) {
            CapToast(toast = toast, onDismiss = { center.dismiss(toast.id) })
        }
    }
}

@Composable
fun CapToast(toast: Toast, onDismiss: () -> Unit, modifier: Modifier = Modifier) {
    val dark = CapTheme.isDark
    val pull = remember(toast.id) { Animatable(0f) }
    val scope = rememberCoroutineScope()
    val dismissAt = with(LocalDensity.current) { 20.dp.toPx() }
    val shape = RoundedCornerShape(24.dp)
    Row(
        modifier =
            modifier
                .offset { IntOffset(0, pull.value.roundToInt()) }
                .draggable(
                    orientation = Orientation.Vertical,
                    state =
                        rememberDraggableState { delta ->
                            val resisted = if (pull.value + delta > 0f) delta / 4 else delta
                            scope.launch { pull.snapTo(pull.value + resisted) }
                        },
                    onDragStopped = { velocity ->
                        if (pull.value < -dismissAt || velocity < -FLING) onDismiss()
                        else pull.animateTo(0f, CapMotion.bouncy(), velocity)
                    },
                )
                .widthIn(max = 520.dp)
                .capFloatingShadow(shape)
                .background(if (dark) ToastNight else CapColorTokens.Midnight, shape)
                .clickable(
                    onClickLabel = stringResource(R.string.toast_dismiss),
                    onClick = onDismiss,
                )
                .semantics { liveRegion = LiveRegionMode.Polite }
                .defaultMinSize(minHeight = CapTheme.touchTarget),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Row(
            modifier =
                Modifier.weight(1f, fill = false)
                    .padding(
                        start = 16.dp,
                        top = 12.dp,
                        end = if (toast.action == null) 20.dp else 4.dp,
                        bottom = 12.dp,
                    ),
            horizontalArrangement = Arrangement.spacedBy(10.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Icon(
                painter = painterResource(toast.icon),
                contentDescription = null,
                modifier = Modifier.size(capIconSize(20.dp)),
                tint =
                    when (toast.style) {
                        Toast.Style.Info -> DarkCapColors.link
                        Toast.Style.Success -> DarkCapColors.success
                        Toast.Style.Error -> DarkCapColors.warning
                    },
            )
            Text(
                text = toast.message,
                color = Color.White,
                maxLines = 3,
                overflow = TextOverflow.Ellipsis,
                style = CapType.secondary.copy(fontWeight = FontWeight.Medium),
            )
        }
        toast.action?.let { action ->
            Box(
                modifier =
                    Modifier.clickable(role = Role.Button) {
                            onDismiss()
                            action.run()
                        }
                        .defaultMinSize(
                            minWidth = CapTheme.touchTarget,
                            minHeight = CapTheme.touchTarget,
                        )
                        .padding(start = 12.dp, end = 18.dp),
                contentAlignment = Alignment.Center,
            ) {
                Text(
                    text = action.label,
                    color = DarkCapColors.link,
                    style = CapType.secondary.copy(fontWeight = FontWeight.Medium),
                )
            }
        }
    }
}

// Clears the tallest bar in the app, so Back, Close and Done stay in reach under a message.
private val BELOW_BARS = 72.dp
private val ToastNight = Color(0xFF242D3C)
private const val FLING = 800f
