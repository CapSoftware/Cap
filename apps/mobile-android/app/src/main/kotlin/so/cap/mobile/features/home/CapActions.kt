package so.cap.mobile.features.home

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.os.Build
import androidx.annotation.DrawableRes
import androidx.annotation.StringRes
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.layout.Box
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.MenuDefaults
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.CustomAccessibilityAction
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.customActions
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.unit.DpOffset
import so.cap.kit.CapSummary
import so.cap.kit.SafeUrl
import so.cap.mobile.R
import so.cap.mobile.app.ToastCenter

enum class CapAction(@StringRes val label: Int, @DrawableRes val icon: Int) {
    CopyLink(R.string.cap_action_copy_link, R.drawable.ic_link),
    Share(R.string.cap_action_share, R.drawable.ic_share),
    MakePrivate(R.string.cap_action_make_private, R.drawable.ic_lock),
    MakePublic(R.string.cap_action_make_public, R.drawable.ic_public),
    Delete(R.string.cap_action_delete, R.drawable.ic_delete);

    companion object {
        fun available(cap: CapSummary, owned: Boolean): List<CapAction> = buildList {
            add(CopyLink)
            if (SafeUrl.web(cap.shareUrl) != null) add(Share)
            if (owned) {
                add(if (cap.isPublic) MakePrivate else MakePublic)
                add(Delete)
            }
        }
    }
}

@Composable
fun CapMenu(
    actions: List<CapAction>,
    expanded: Boolean,
    offset: DpOffset,
    onDismiss: () -> Unit,
    onAction: (CapAction) -> Unit,
) {
    DropdownMenu(expanded = expanded, onDismissRequest = onDismiss, offset = offset) {
        actions.forEach { action ->
            if (action != CapAction.CopyLink && action != CapAction.Share) HorizontalDivider()
            val color =
                if (action == CapAction.Delete) {
                    MaterialTheme.colorScheme.error
                } else {
                    MaterialTheme.colorScheme.onSurface
                }
            DropdownMenuItem(
                text = { Text(stringResource(action.label)) },
                onClick = {
                    onDismiss()
                    onAction(action)
                },
                leadingIcon = { Icon(painterResource(action.icon), contentDescription = null) },
                colors = MenuDefaults.itemColors(textColor = color, leadingIconColor = color),
            )
        }
    }
}

@Composable
fun CapPressable(
    cap: CapSummary,
    owned: Boolean,
    onClick: () -> Unit,
    onAction: (CapAction) -> Unit,
    modifier: Modifier = Modifier,
    content: @Composable () -> Unit,
) {
    val actions = CapAction.available(cap, owned)
    val actionLabels = actions.map { stringResource(it.label) }
    val visibility = stringResource(if (cap.isPublic) R.string.cap_public else R.string.cap_private)
    val haptics = LocalHapticFeedback.current
    val density = LocalDensity.current
    var pressedAt by remember { mutableStateOf(Offset.Zero) }
    var height by remember { mutableIntStateOf(0) }
    var menuOffset by remember { mutableStateOf<DpOffset?>(null) }
    CapMenu(
        actions = actions,
        expanded = menuOffset != null,
        offset = menuOffset ?: DpOffset.Zero,
        onDismiss = { menuOffset = null },
        onAction = onAction,
    )
    Box(
        modifier =
            modifier
                .onSizeChanged { height = it.height }
                .pointerInput(Unit) {
                    awaitEachGesture {
                        pressedAt = awaitFirstDown(requireUnconsumed = false).position
                    }
                }
                .combinedClickable(
                    onClickLabel = stringResource(R.string.cap_open_action),
                    onLongClickLabel = stringResource(R.string.cap_actions_action),
                    role = Role.Button,
                    onLongClick = {
                        haptics.performHapticFeedback(HapticFeedbackType.LongPress)
                        menuOffset =
                            with(density) {
                                DpOffset(pressedAt.x.toDp(), (pressedAt.y - height).toDp())
                            }
                    },
                    onClick = onClick,
                )
                .semantics {
                    stateDescription = visibility
                    customActions =
                        actions.zip(actionLabels) { action, label ->
                            CustomAccessibilityAction(label) {
                                onAction(action)
                                true
                            }
                        }
                }
    ) {
        content()
    }
}

@Composable
fun DeleteCapDialog(cap: CapSummary, onConfirm: () -> Unit, onDismiss: () -> Unit) {
    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text(stringResource(R.string.cap_delete_title)) },
        text = { Text(stringResource(R.string.cap_delete_message, cap.title)) },
        confirmButton = {
            TextButton(
                onClick = onConfirm,
                colors =
                    ButtonDefaults.textButtonColors(contentColor = MaterialTheme.colorScheme.error),
            ) {
                Text(stringResource(R.string.cap_delete_confirm))
            }
        },
        dismissButton = {
            TextButton(onClick = onDismiss) { Text(stringResource(R.string.action_cancel)) }
        },
    )
}

// Android 13 and later show their own confirmation when an app copies, so the toast is for the
// versions that show nothing.
fun copyCapLink(context: Context, cap: CapSummary, toasts: ToastCenter) =
    copyLink(context, cap.shareUrl, toasts)

fun copyLink(context: Context, shareUrl: String, toasts: ToastCenter) {
    val url = SafeUrl.web(shareUrl) ?: return
    val label = context.getString(R.string.cap_link_clip_label)
    context
        .getSystemService(ClipboardManager::class.java)
        .setPrimaryClip(ClipData.newPlainText(label, url))
    if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) {
        toasts.show(context.getString(R.string.cap_link_copied), R.drawable.ic_link)
    }
}

fun shareCap(context: Context, cap: CapSummary) {
    val url = SafeUrl.web(cap.shareUrl) ?: return
    val send =
        Intent(Intent.ACTION_SEND)
            .setType("text/plain")
            .putExtra(Intent.EXTRA_TEXT, url)
            .putExtra(Intent.EXTRA_SUBJECT, cap.title)
            .putExtra(Intent.EXTRA_TITLE, cap.title)
    context.startActivity(Intent.createChooser(send, null))
}
