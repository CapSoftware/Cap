package so.cap.mobile.features.home

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.os.Build
import androidx.annotation.DrawableRes
import androidx.annotation.StringRes
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import so.cap.kit.CapSummary
import so.cap.kit.SafeUrl
import so.cap.mobile.R
import so.cap.mobile.app.ToastCenter
import so.cap.mobile.designsystem.CapButton
import so.cap.mobile.designsystem.CapButtonStyle
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType

enum class CapAction(@StringRes val label: Int, @DrawableRes val icon: Int) {
    CopyLink(R.string.cap_action_copy_link, CapIcons.Link),
    Share(R.string.cap_action_share, CapIcons.Share),
    Rename(R.string.cap_action_rename, CapIcons.Edit),
    MakePrivate(R.string.cap_action_make_private, CapIcons.Lock),
    MakePublic(R.string.cap_action_make_public, CapIcons.Globe),
    Delete(R.string.cap_action_delete, CapIcons.Delete);

    companion object {
        fun available(cap: CapSummary, owned: Boolean): List<CapAction> = buildList {
            add(CopyLink)
            if (SafeUrl.web(cap.shareUrl) != null) add(Share)
            if (owned) {
                add(Rename)
                add(if (cap.isPublic) MakePrivate else MakePublic)
                add(Delete)
            }
        }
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
        CapButton(stringResource(R.string.library_keep), onDismiss, Modifier.fillMaxWidth())
        CapButton(
            stringResource(R.string.cap_delete_confirm),
            onConfirm,
            Modifier.fillMaxWidth().padding(top = 8.dp),
            style = CapButtonStyle.Destructive,
        )
    }
}

// Android 13 and later show their own confirmation when an app copies, so the toast is for the
// versions that show nothing.
fun copyCapLink(context: Context, cap: CapSummary, toasts: ToastCenter) =
    copyLink(context, cap.shareUrl, toasts)

fun copyLink(context: Context, shareUrl: String, toasts: ToastCenter) {
    val url = SafeUrl.web(shareUrl) ?: return
    copyText(context, url)
    if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) {
        toasts.show(context.getString(R.string.cap_link_copied), CapIcons.Link)
    }
}

internal fun copyCapLinks(context: Context, caps: List<CapSummary>, toasts: ToastCenter) {
    val urls = caps.mapNotNull { SafeUrl.web(it.shareUrl) }
    if (urls.isEmpty()) return
    copyText(context, urls.joinToString("\n"))
    toasts.show(
        context.resources.getQuantityString(R.plurals.library_links_copied, urls.size, urls.size),
        CapIcons.Link,
    )
}

private fun copyText(context: Context, text: String) {
    val label = context.getString(R.string.cap_link_clip_label)
    context
        .getSystemService(ClipboardManager::class.java)
        .setPrimaryClip(ClipData.newPlainText(label, text))
}

fun shareCap(context: Context, cap: CapSummary) = shareCaps(context, listOf(cap))

internal fun shareCaps(context: Context, caps: List<CapSummary>) {
    val shared = caps.filter { SafeUrl.web(it.shareUrl) != null }
    if (shared.isEmpty()) return
    val links = shared.mapNotNull { SafeUrl.web(it.shareUrl) }.joinToString("\n")
    val send = Intent(Intent.ACTION_SEND).setType("text/plain").putExtra(Intent.EXTRA_TEXT, links)
    shared.singleOrNull()?.title?.let { title ->
        send.putExtra(Intent.EXTRA_SUBJECT, title).putExtra(Intent.EXTRA_TITLE, title)
    }
    context.startActivity(Intent.createChooser(send, null))
}
