package so.cap.mobile.features.cap

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.os.Build
import androidx.annotation.DrawableRes
import androidx.compose.foundation.layout.Box
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.MenuDefaults
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import so.cap.kit.CapDetail
import so.cap.kit.CapEditState
import so.cap.kit.CapFormat
import so.cap.kit.CapSummary
import so.cap.kit.LinkAccess
import so.cap.kit.SafeUrl
import so.cap.mobile.R
import so.cap.mobile.app.SessionModel
import so.cap.mobile.app.ToastCenter
import so.cap.mobile.designsystem.LocalCapEnvironment
import so.cap.mobile.designsystem.openInBrowser
import so.cap.mobile.features.home.DeleteCapDialog
import so.cap.mobile.features.home.copyCapLink
import so.cap.mobile.features.home.shareCap

@Composable
internal fun CapMoreActions(
    model: CapDetailModel,
    player: CapPlayer?,
    detail: CapDetail,
    session: SessionModel,
    onClose: () -> Unit,
    onEdit: (CapEditState) -> Unit,
    onAnalytics: (CapSummary) -> Unit,
) {
    val context = LocalContext.current
    val environment = LocalCapEnvironment.current
    val cap = detail.cap
    val webUrl = SafeUrl.web(cap.shareUrl)
    val owned = cap.isOwned(session.credentials.userId)
    val management = model.management
    val videos = remember(context) { DeviceVideos(context.applicationContext) }
    var expanded by remember { mutableStateOf(false) }
    var dialog by rememberSaveable { mutableStateOf<MoreDialog?>(null) }
    val isGone = management.isGone
    LaunchedEffect(isGone) { if (isGone) onClose() }
    when (dialog) {
        MoreDialog.Rename ->
            RenameDialog(
                title = cap.title,
                onSave = { title ->
                    dialog = null
                    management.rename(title)
                },
                onDismiss = { dialog = null },
            )
        MoreDialog.Password -> {
            LaunchedEffect(management.passwordSaved) {
                if (management.passwordSaved) {
                    management.forgetPasswordSaved()
                    dialog = null
                }
            }
            PasswordSheet(
                isProtected = cap.isProtected,
                isSaving = management.savingPassword,
                onSave = { management.setPassword(it) },
                onDismiss = { dialog = null },
            )
        }
        MoreDialog.Delete ->
            DeleteCapDialog(
                cap = cap,
                onConfirm = {
                    dialog = null
                    management.delete()
                },
                onDismiss = { dialog = null },
            )
        MoreDialog.Report ->
            ReportDialog(
                onReport = { reason ->
                    dialog = null
                    management.report(reason)
                },
                onDismiss = { dialog = null },
            )
        MoreDialog.Block ->
            BlockDialog(
                ownerName = cap.ownerName,
                onBlock = {
                    dialog = null
                    management.blockOwner()
                },
                onDismiss = { dialog = null },
            )
        null -> {}
    }
    if (webUrl != null) {
        IconButton(onClick = { shareCap(context, cap) }) {
            Icon(
                painterResource(R.drawable.ic_share),
                contentDescription = stringResource(R.string.cap_action_share),
            )
        }
    }
    Box {
        IconButton(onClick = { expanded = true }) {
            Icon(
                painterResource(R.drawable.ic_more_horiz),
                contentDescription = stringResource(R.string.cap_more),
            )
        }
        DropdownMenu(expanded = expanded, onDismissRequest = { expanded = false }) {
            fun pick(action: () -> Unit): () -> Unit = {
                expanded = false
                action()
            }
            MoreItem(
                stringResource(R.string.cap_action_copy_link),
                R.drawable.ic_link,
                onClick = pick { copyCapLink(context, cap, session.toasts) },
            )
            val time = player?.currentTime?.takeIf { it > 0.5 && !detail.viewer.isScreenshot }
            if (time != null) {
                MoreItem(
                    stringResource(R.string.cap_action_copy_link_at, CapFormat.timestamp(time)),
                    R.drawable.ic_schedule,
                    onClick =
                        pick {
                            copyCapLinkAt(
                                context,
                                environment.shareUrl(model.id, time),
                                time,
                                session.toasts,
                            )
                        },
                )
            }
            if (owned && !detail.viewer.isScreenshot) {
                HorizontalDivider()
                MoreItem(
                    stringResource(R.string.cap_action_edit),
                    R.drawable.ic_content_cut,
                    enabled = !cap.isProcessing && !model.isOpeningEditor,
                    onClick =
                        pick {
                            player?.player?.pause()
                            model.openEditor(onEdit)
                        },
                )
            }
            if (owned) {
                HorizontalDivider()
                MoreItem(
                    stringResource(
                        if (cap.isPublic) R.string.cap_action_make_private
                        else R.string.cap_action_make_public
                    ),
                    if (cap.isPublic) R.drawable.ic_lock else R.drawable.ic_public,
                    enabled = !management.updatingSharing,
                    onClick = pick { management.setPublic(!cap.isPublic) },
                )
                val linkAccess = cap.linkAccess
                if (cap.isPublic && linkAccess != null) {
                    val anyone = linkAccess == LinkAccess.ANYONE
                    MoreItem(
                        stringResource(
                            if (anyone) R.string.cap_action_limit_to_organization
                            else R.string.cap_action_open_to_anyone
                        ),
                        if (anyone) R.drawable.ic_group else R.drawable.ic_link,
                        enabled = !management.updatingSharing,
                        onClick =
                            pick {
                                management.setLinkAccess(
                                    if (anyone) LinkAccess.RESTRICTED else LinkAccess.ANYONE
                                )
                            },
                    )
                }
                MoreItem(
                    stringResource(R.string.cap_action_rename),
                    R.drawable.ic_edit,
                    onClick = pick { dialog = MoreDialog.Rename },
                )
                MoreItem(
                    stringResource(
                        if (cap.isProtected) R.string.cap_action_change_password
                        else R.string.cap_action_add_password
                    ),
                    R.drawable.ic_key,
                    onClick =
                        pick {
                            management.forgetPasswordSaved()
                            dialog = MoreDialog.Password
                        },
                )
                MoreItem(
                    stringResource(R.string.cap_action_analytics),
                    R.drawable.ic_monitoring,
                    onClick = pick { onAnalytics(cap) },
                )
            }
            if (detail.viewer.canDownload && !detail.viewer.isScreenshot) {
                HorizontalDivider()
                MoreItem(
                    stringResource(R.string.cap_action_save_to_device),
                    R.drawable.ic_download,
                    enabled = !management.isSaving && !cap.isProcessing,
                    onClick = pick { management.saveToDevice(videos) },
                )
            }
            if (webUrl != null) {
                HorizontalDivider()
                MoreItem(
                    stringResource(R.string.cap_open_in_browser),
                    R.drawable.ic_open_in_new,
                    onClick = pick { openInBrowser(context, webUrl) },
                )
            }
            if (owned) {
                HorizontalDivider()
                MoreItem(
                    stringResource(R.string.cap_action_delete),
                    R.drawable.ic_delete,
                    destructive = true,
                    onClick = pick { dialog = MoreDialog.Delete },
                )
            } else {
                HorizontalDivider()
                MoreItem(
                    stringResource(R.string.cap_action_report),
                    R.drawable.ic_flag,
                    onClick = pick { dialog = MoreDialog.Report },
                )
                if (cap.ownerId != null) {
                    MoreItem(
                        stringResource(R.string.cap_action_block_owner),
                        R.drawable.ic_back_hand,
                        destructive = true,
                        onClick = pick { dialog = MoreDialog.Block },
                    )
                }
            }
        }
    }
}

private enum class MoreDialog {
    Rename,
    Password,
    Delete,
    Report,
    Block,
}

@Composable
private fun MoreItem(
    text: String,
    @DrawableRes icon: Int,
    enabled: Boolean = true,
    destructive: Boolean = false,
    onClick: () -> Unit,
) {
    val color =
        if (destructive) MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.onSurface
    DropdownMenuItem(
        text = { Text(text) },
        onClick = onClick,
        enabled = enabled,
        leadingIcon = { Icon(painterResource(icon), contentDescription = null) },
        colors = MenuDefaults.itemColors(textColor = color, leadingIconColor = color),
    )
}

private fun copyCapLinkAt(context: Context, url: String, seconds: Double, toasts: ToastCenter) {
    val label = context.getString(R.string.cap_link_clip_label)
    context
        .getSystemService(ClipboardManager::class.java)
        .setPrimaryClip(ClipData.newPlainText(label, url))
    if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) {
        toasts.show(
            context.getString(R.string.cap_link_at_copied, CapFormat.timestamp(seconds)),
            R.drawable.ic_link,
        )
    }
}
