package so.cap.mobile.features.cap

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.os.Build
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import so.cap.kit.CapDetail
import so.cap.kit.CapEditState
import so.cap.kit.CapFormat
import so.cap.kit.CapSummary
import so.cap.kit.LinkAccess
import so.cap.kit.SafeUrl
import so.cap.mobile.R
import so.cap.mobile.app.SessionModel
import so.cap.mobile.app.ToastCenter
import so.cap.mobile.designsystem.CapHairline
import so.cap.mobile.designsystem.CapHairlineRow
import so.cap.mobile.designsystem.CapPrimaryButton
import so.cap.mobile.designsystem.CapRadioRow
import so.cap.mobile.designsystem.CapSwitch
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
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
    val management = model.management
    var sheetOpen by rememberSaveable { mutableStateOf(false) }
    val isGone = management.isGone
    LaunchedEffect(isGone) { if (isGone) onClose() }
    Box(
        modifier =
            Modifier.defaultMinSize(minWidth = CapTheme.touchTarget)
                .height(CapTheme.touchTarget)
                .clickable(role = Role.Button) { sheetOpen = true }
                .padding(horizontal = 12.dp)
                .semantics(mergeDescendants = true) { role = Role.Button },
        contentAlignment = Alignment.Center,
    ) {
        Text(
            stringResource(R.string.cap_action_share),
            color = MaterialTheme.colorScheme.onSurface,
            style = CapType.bodyStrong,
        )
    }
    if (sheetOpen) {
        CapShareSheet(
            model,
            player,
            detail,
            session,
            onEdit,
            onAnalytics,
            onDismiss = { sheetOpen = false },
        )
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun CapShareSheet(
    model: CapDetailModel,
    player: CapPlayer?,
    detail: CapDetail,
    session: SessionModel,
    onEdit: (CapEditState) -> Unit,
    onAnalytics: (CapSummary) -> Unit,
    onDismiss: () -> Unit,
) {
    val context = LocalContext.current
    val environment = LocalCapEnvironment.current
    val cap = detail.cap
    val webUrl = SafeUrl.web(cap.shareUrl)
    val owned = cap.isOwned(session.credentials.userId)
    val management = model.management
    val videos = remember(context) { DeviceVideos(context.applicationContext) }
    var dialog by rememberSaveable { mutableStateOf<MoreDialog?>(null) }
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
    LaunchedEffect(management) { management.loadSharingAudience() }
    ModalBottomSheet(
        onDismissRequest = onDismiss,
        scrimColor = Color(0x80111111),
        dragHandle = null,
    ) {
        Column(
            Modifier.fillMaxWidth()
                .verticalScroll(rememberScrollState())
                .padding(start = 24.dp, end = 24.dp, bottom = 20.dp)
        ) {
            Row(
                Modifier.fillMaxWidth().height(48.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text(
                    stringResource(R.string.cap_action_share),
                    modifier = Modifier.weight(1f),
                    style = CapType.detailTitle,
                )
                Text(
                    stringResource(R.string.cap_done),
                    modifier =
                        Modifier.defaultMinSize(minWidth = CapTheme.touchTarget)
                            .height(CapTheme.touchTarget)
                            .clickable(role = Role.Button, onClick = onDismiss)
                            .padding(horizontal = 8.dp)
                            .semantics(mergeDescendants = true) { role = Role.Button },
                    color = MaterialTheme.colorScheme.onSurface,
                    style = CapType.bodyStrong,
                )
            }
            CapHairlineRow(minHeight = 60.dp, bottomHairline = true) {
                Text(
                    cap.shareUrl,
                    modifier = Modifier.weight(1f).padding(end = 16.dp),
                    style = CapType.bodyStrong,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
                CapPrimaryButton(
                    onClick = { copyCapLink(context, cap, session.toasts) },
                    height = 44.dp,
                ) {
                    Text(stringResource(R.string.cap_action_copy_link))
                }
            }
            SheetRow(stringResource(R.string.cap_action_share_link)) { shareCap(context, cap) }
            if (owned) {
                Text(
                    stringResource(R.string.cap_share_who_can_watch),
                    modifier = Modifier.padding(top = 18.dp, bottom = 4.dp),
                    color = CapTheme.colors.textSecondary,
                    style = CapType.small,
                )
                val audience = management.sharingAudience
                if (audience != null) {
                    val restricted = cap.isPublic && cap.linkRestricted == true
                    if (!audience.hasOrganizationRestriction || audience.canOpenToAnyone) {
                        CapRadioRow(
                            stringResource(R.string.cap_audience_anyone),
                            selected = cap.isPublic && !restricted,
                            onClick = {
                                if (audience.canOpenToAnyone) {
                                    management.setAudience(isPublic = true, LinkAccess.ANYONE)
                                } else {
                                    management.setPublic(true)
                                }
                            },
                        )
                    }
                    if (audience.hasOrganizationRestriction) {
                        CapRadioRow(
                            stringResource(R.string.cap_audience_organization),
                            selected = cap.isPublic && restricted,
                            onClick = {
                                if (audience.canOpenToAnyone) {
                                    management.setAudience(isPublic = true, LinkAccess.RESTRICTED)
                                } else {
                                    management.setPublic(true)
                                }
                            },
                        )
                    }
                } else if (management.sharingAudienceError != null) {
                    Text(
                        stringResource(R.string.cap_audience_load_failed),
                        modifier = Modifier.padding(top = 10.dp),
                        color = MaterialTheme.colorScheme.error,
                        style = CapType.small,
                    )
                    SheetRow(stringResource(R.string.cap_retry)) {
                        management.loadSharingAudience()
                    }
                }
                CapRadioRow(
                    stringResource(R.string.cap_audience_private),
                    selected = !cap.isPublic,
                    onClick = { management.setPublic(false) },
                    bottomHairline = false,
                )
                CapHairlineRow(minHeight = 60.dp, topHairline = false, bottomHairline = true) {
                    Text(
                        stringResource(R.string.cap_password_sheet_title),
                        modifier = Modifier.weight(1f),
                        style = CapType.body,
                    )
                    CapSwitch(
                        checked = cap.isProtected,
                        enabled = !management.savingPassword,
                        contentDescription = stringResource(R.string.cap_password_sheet_title),
                        onCheckedChange = { protect ->
                            if (protect) {
                                management.forgetPasswordSaved()
                                dialog = MoreDialog.Password
                            } else {
                                management.setPassword(null)
                            }
                        },
                    )
                }
                if (cap.isProtected) {
                    SheetRow(stringResource(R.string.cap_action_change_password)) {
                        management.forgetPasswordSaved()
                        dialog = MoreDialog.Password
                    }
                }
                SheetRow(stringResource(R.string.cap_action_rename)) { dialog = MoreDialog.Rename }
                if (detail.viewer.canDownload && !detail.viewer.isScreenshot) {
                    SheetRow(
                        stringResource(R.string.cap_action_download_to_phone),
                        enabled = !management.isSaving && !cap.isProcessing,
                    ) {
                        management.saveToDevice(videos)
                    }
                }
                if (!detail.viewer.isScreenshot) {
                    SheetRow(
                        stringResource(R.string.cap_action_edit),
                        enabled = !cap.isProcessing && !model.isOpeningEditor,
                    ) {
                        player?.player?.pause()
                        model.openEditor(onEdit)
                    }
                }
                SheetRow(stringResource(R.string.cap_action_analytics)) { onAnalytics(cap) }
                SheetRow(stringResource(R.string.cap_action_delete_this_cap), destructive = true) {
                    dialog = MoreDialog.Delete
                }
            }
            if (!owned && detail.viewer.canDownload && !detail.viewer.isScreenshot) {
                SheetRow(
                    stringResource(R.string.cap_action_download_to_phone),
                    enabled = !management.isSaving && !cap.isProcessing,
                ) {
                    management.saveToDevice(videos)
                }
            }
            val time = player?.currentTime?.takeIf { it > 0.5 && !detail.viewer.isScreenshot }
            if (time != null) {
                SheetRow(
                    stringResource(R.string.cap_action_copy_link_at, CapFormat.timestamp(time))
                ) {
                    copyCapLinkAt(
                        context,
                        environment.shareUrl(model.id, time),
                        time,
                        session.toasts,
                    )
                }
            }
            if (webUrl != null) {
                SheetRow(stringResource(R.string.cap_open_in_browser)) {
                    openInBrowser(context, webUrl)
                }
            }
            if (!owned) {
                CapHairline(Modifier.padding(vertical = 8.dp))
                SheetRow(stringResource(R.string.cap_action_report)) { dialog = MoreDialog.Report }
                if (cap.ownerId != null) {
                    SheetRow(stringResource(R.string.cap_action_block_owner), destructive = true) {
                        dialog = MoreDialog.Block
                    }
                }
            }
        }
    }
}

@Composable
private fun SheetRow(
    text: String,
    enabled: Boolean = true,
    destructive: Boolean = false,
    onClick: () -> Unit,
) {
    Row(
        Modifier.fillMaxWidth()
            .height(52.dp)
            .clickable(enabled = enabled, role = Role.Button, onClick = onClick)
            .semantics(mergeDescendants = true) { role = Role.Button },
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(
            text,
            color =
                when {
                    !enabled -> CapTheme.colors.textSecondary
                    destructive -> MaterialTheme.colorScheme.error
                    else -> MaterialTheme.colorScheme.onSurface
                },
            style = CapType.body,
        )
    }
    CapHairline()
}

private enum class MoreDialog {
    Rename,
    Password,
    Delete,
    Report,
    Block,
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
