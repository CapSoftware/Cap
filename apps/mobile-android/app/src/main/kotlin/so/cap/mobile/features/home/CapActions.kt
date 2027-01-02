package so.cap.mobile.features.home

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.content.res.Resources
import android.os.Build
import androidx.annotation.DrawableRes
import androidx.annotation.StringRes
import so.cap.kit.CapSummary
import so.cap.kit.SafeUrl
import so.cap.mobile.R
import so.cap.mobile.app.SessionModel
import so.cap.mobile.app.Toast
import so.cap.mobile.app.ToastCenter
import so.cap.mobile.designsystem.CapIcons

enum class CapAction(@StringRes val label: Int, @DrawableRes val icon: Int) {
    CopyLink(R.string.cap_action_copy_link, CapIcons.Link),
    Share(R.string.cap_action_share, CapIcons.Share),
    Rename(R.string.cap_action_rename, CapIcons.Edit),
    MakePrivate(R.string.cap_action_make_private, CapIcons.Lock),
    MakePublic(R.string.cap_action_make_public, CapIcons.Globe),
    Delete(R.string.cap_action_delete, CapIcons.Delete),
    StopUpload(R.string.library_stop_upload, CapIcons.Close);

    companion object {
        fun available(
            cap: CapSummary,
            owned: Boolean,
            isUploading: Boolean = false,
        ): List<CapAction> = buildList {
            add(CopyLink)
            if (SafeUrl.web(cap.shareUrl) != null) add(Share)
            if (owned) {
                add(Rename)
                add(if (cap.isPublic) MakePrivate else MakePublic)
                add(if (isUploading) StopUpload else Delete)
            }
        }
    }
}

/** Deletes the person's own [caps] at once and offers Undo. False when there was nothing to do. */
fun deleteCaps(
    context: Context,
    session: SessionModel,
    caps: List<CapSummary>,
    message: String? = null,
    onUndo: () -> Unit = {},
): Boolean {
    val resources = context.resources
    val owned = caps.filter { it.isOwned(session.credentials.userId) }
    if (owned.isEmpty()) {
        session.toasts.show(
            resources.getString(R.string.library_delete_not_yours),
            CapIcons.Info,
            Toast.Style.Info,
        )
        return false
    }
    if (!session.deletions.delete(owned)) return false
    session.toasts.show(
        message ?: deletionMessage(resources, owned.size, caps.size - owned.size),
        CapIcons.Delete,
        Toast.Style.Info,
        Toast.Action(resources.getString(R.string.library_undo)) {
            session.deletions.undo()
            onUndo()
        },
    )
    return true
}

private fun deletionMessage(resources: Resources, deleted: Int, kept: Int): String {
    val done =
        if (deleted == 1) resources.getString(R.string.library_deleted_one)
        else resources.getQuantityString(R.plurals.library_deleted, deleted, deleted)
    if (kept == 0) return done
    return "$done ${resources.getQuantityString(R.plurals.library_not_yours, kept, kept)}"
}

// Android 13 and later show their own confirmation when an app copies, so the toast is for the
// versions that show nothing.
fun copyCapLink(context: Context, cap: CapSummary, toasts: ToastCenter) =
    copyLink(context, cap.shareUrl, toasts)

/** Without [toasts] the button that copied says so itself. */
fun copyLink(context: Context, shareUrl: String, toasts: ToastCenter?) {
    val url = SafeUrl.web(shareUrl) ?: return
    copyText(context, url)
    if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) {
        toasts?.show(context.getString(R.string.cap_link_copied), CapIcons.Link)
    }
}

internal fun copyCapLinks(context: Context, caps: List<CapSummary>, toasts: ToastCenter) {
    val urls = caps.mapNotNull { SafeUrl.web(it.shareUrl) }
    if (urls.isEmpty()) return
    copyText(context, urls.joinToString("\n"))
    if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) {
        val copied = R.plurals.library_links_copied
        toasts.show(
            context.resources.getQuantityString(copied, urls.size, urls.size),
            CapIcons.Link,
        )
    }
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
