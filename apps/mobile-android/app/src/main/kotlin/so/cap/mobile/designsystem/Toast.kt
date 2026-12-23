package so.cap.mobile.designsystem

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.slideInVertically
import androidx.compose.animation.slideOutVertically
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.minimumInteractiveComponentSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.node.Ref
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import so.cap.mobile.R
import so.cap.mobile.app.Toast
import so.cap.mobile.app.ToastCenter

private val ToastShape = RoundedCornerShape(26.dp)

@Composable
fun ToastHost(center: ToastCenter, modifier: Modifier = Modifier) {
    val current by center.current.collectAsState()
    val last = remember { Ref<Toast>() }
    val toast = current ?: last.value
    last.value = toast

    val haptics = LocalHapticFeedback.current
    LaunchedEffect(current?.id) {
        val shown = current ?: return@LaunchedEffect
        haptics.performHapticFeedback(
            if (shown.style == Toast.Style.Error) HapticFeedbackType.Reject
            else HapticFeedbackType.Confirm
        )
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
                .padding(start = 24.dp, top = 6.dp, end = 24.dp),
        enter = slideInVertically(CapMotion.toastEnter()) { -it } + fadeIn(CapMotion.toastEnter()),
        exit = slideOutVertically(CapMotion.toastExit()) { -it } + fadeOut(CapMotion.toastExit()),
    ) {
        if (toast != null) {
            ToastSurface(toast = toast, onDismiss = { center.dismiss(toast.id) })
        }
    }
}

@Composable
private fun ToastSurface(toast: Toast, onDismiss: () -> Unit) {
    val iconSize = with(LocalDensity.current) { CapType.body.lineHeight.toDp() }
    Surface(
        modifier =
            Modifier.clip(ToastShape)
                .clickable(
                    onClickLabel = stringResource(R.string.toast_dismiss),
                    onClick = onDismiss,
                )
                .semantics { liveRegion = LiveRegionMode.Polite },
        shape = ToastShape,
        color = MaterialTheme.colorScheme.surfaceContainerHigh,
        shadowElevation = 6.dp,
    ) {
        Row(
            modifier = Modifier.padding(horizontal = 18.dp, vertical = 12.dp),
            horizontalArrangement = Arrangement.spacedBy(10.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Icon(
                painter = painterResource(toast.icon),
                contentDescription = null,
                modifier = Modifier.size(iconSize),
                tint =
                    when (toast.style) {
                        Toast.Style.Info -> MaterialTheme.colorScheme.primary
                        Toast.Style.Success -> CapTheme.colors.success
                        Toast.Style.Error -> CapTheme.colors.warning
                    },
            )
            Text(
                text = toast.message,
                modifier = Modifier.weight(1f, fill = false),
                maxLines = 3,
                overflow = TextOverflow.Ellipsis,
                style = CapType.subheadline.copy(fontWeight = FontWeight.Medium),
            )
            toast.undo?.let { undo ->
                Text(
                    stringResource(R.string.toast_undo),
                    modifier =
                        Modifier.clip(ToastShape)
                            .clickable(role = Role.Button) {
                                onDismiss()
                                undo()
                            }
                            .minimumInteractiveComponentSize()
                            .padding(horizontal = 4.dp),
                    color = CapTheme.colors.link,
                    style = CapType.control,
                )
            }
        }
    }
}
