package so.cap.mobile.features.home

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.os.Build
import androidx.annotation.DrawableRes
import androidx.annotation.StringRes
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.CustomAccessibilityAction
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.customActions
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.unit.dp
import so.cap.kit.CapSummary
import so.cap.kit.SafeUrl
import so.cap.mobile.R
import so.cap.mobile.app.ToastCenter
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapPrimaryButton
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType

enum class CapAction(@StringRes val label: Int, @DrawableRes val icon: Int) {
    CopyLink(R.string.cap_action_copy_link, CapIcons.Link),
    Share(R.string.cap_action_share, CapIcons.Share),
    MakePrivate(R.string.cap_action_make_private, CapIcons.Lock),
    MakePublic(R.string.cap_action_make_public, CapIcons.Globe),
    Delete(R.string.cap_action_delete, CapIcons.Delete);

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
    var menuOpen by remember(cap.id) { mutableStateOf(false) }
    if (menuOpen) {
        LibrarySheet(
            title = cap.title.ifEmpty { stringResource(R.string.cap_untitled) },
            onDismiss = { menuOpen = false },
            closeLabel = stringResource(R.string.recorder_close),
        ) {
            actions.forEach { action ->
                LibraryAction(
                    label = stringResource(action.label),
                    icon = action.icon,
                    destructive = action == CapAction.Delete,
                    onClick = {
                        menuOpen = false
                        onAction(action)
                    },
                )
            }
        }
    }
    Box(
        modifier =
            modifier
                .combinedClickable(
                    onClickLabel = stringResource(R.string.cap_open_action),
                    onLongClickLabel = stringResource(R.string.cap_actions_action),
                    role = Role.Button,
                    onLongClick = { menuOpen = true },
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
    LibrarySheet(title = stringResource(R.string.cap_delete_title), onDismiss = onDismiss) {
        Text(
            stringResource(
                R.string.cap_delete_message,
                cap.title.ifEmpty { stringResource(R.string.cap_untitled) },
            ),
            style = CapType.bodyText,
            color = CapTheme.colors.onCanvasSecondary,
            modifier = Modifier.padding(bottom = 20.dp),
        )
        CapPrimaryButton(stringResource(R.string.library_keep), onDismiss, Modifier.fillMaxWidth())
        TextButton(onClick = onConfirm, modifier = Modifier.fillMaxWidth()) {
            Text(
                stringResource(R.string.cap_delete_confirm),
                color = MaterialTheme.colorScheme.error,
                style = CapType.control,
            )
        }
    }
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
        toasts.show(context.getString(R.string.cap_link_copied), CapIcons.Link)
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
