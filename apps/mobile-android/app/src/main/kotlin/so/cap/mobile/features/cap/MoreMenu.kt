package so.cap.mobile.features.cap

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.os.Build
import androidx.annotation.DrawableRes
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.SheetValue
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.rememberBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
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
import so.cap.mobile.designsystem.CapIconButton
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapPrimaryButton
import so.cap.mobile.designsystem.CapRadioRow
import so.cap.mobile.designsystem.CapSwitch
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.LocalCapEnvironment
import so.cap.mobile.designsystem.monospacedDigit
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
    val context = LocalContext.current
    val isGone = management.isGone
    LaunchedEffect(isGone) { if (isGone) onClose() }
    if (SafeUrl.web(detail.cap.shareUrl) != null) {
        CapIconButton(
            CapIcons.Link,
            stringResource(R.string.cap_action_copy_link),
            onClick = { copyCapLink(context, detail.cap, session.toasts) },
            tint = Color.White,
        )
    }
    Row(
        modifier =
            Modifier.defaultMinSize(CapTheme.touchTarget, CapTheme.touchTarget)
                .clip(RoundedCornerShape(12.dp))
                .clickable(role = Role.Button) { sheetOpen = true }
                .padding(start = 8.dp, end = 12.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Icon(
            painterResource(CapIcons.Share),
            null,
            tint = Color.White,
            modifier = Modifier.size(20.dp),
        )
        Text(
            stringResource(R.string.cap_action_share),
            modifier = Modifier.padding(start = 8.dp),
            color = Color.White,
            style = CapType.control,
        )
    }
    if (sheetOpen) {
        CapShareSheet(
            model,
            player,
            detail,
            session,
            onEdit = { state ->
                sheetOpen = false
                onEdit(state)
            },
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
    val time =
        rememberSaveable(model.id.rawValue) { player?.currentTime ?: 0.0 }
            .takeIf {
                it >= 1.0 &&
                    !detail.viewer.isScreenshot &&
                    !detail.viewer.overShareLimit &&
                    !model.playbackFailed
            }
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
        sheetState =
            rememberBottomSheetState(
                SheetValue.Hidden,
                setOf(SheetValue.Hidden, SheetValue.Expanded),
            ),
        containerColor = CapTheme.colors.canvas,
        contentColor = CapTheme.colors.onCanvas,
        scrimColor = Color(0x80111111),
        dragHandle = null,
    ) {
        Column(
            Modifier.fillMaxWidth()
                .verticalScroll(rememberScrollState())
                .padding(start = 24.dp, end = 24.dp, bottom = 20.dp)
        ) {
            Row(
                Modifier.fillMaxWidth().heightIn(min = CapTheme.touchTarget),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text(
                    stringResource(R.string.cap_action_share),
                    modifier = Modifier.weight(1f),
                    style = CapType.panelHeading,
                )
                Text(
                    stringResource(R.string.cap_done),
                    modifier =
                        Modifier.defaultMinSize(minWidth = CapTheme.touchTarget)
                            .heightIn(min = CapTheme.touchTarget)
                            .clickable(role = Role.Button, onClick = onDismiss)
                            .padding(horizontal = 8.dp)
                            .semantics(mergeDescendants = true) { role = Role.Button },
                    color = CapTheme.colors.link,
                    style = CapType.control,
                )
            }
            if (webUrl != null) {
                Row(
                    Modifier.fillMaxWidth().heightIn(min = 56.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Text(
                        webUrl,
                        modifier = Modifier.weight(1f),
                        style = CapType.control,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                    CapIconButton(
                        CapIcons.Copy,
                        stringResource(R.string.cap_action_copy_link),
                        onClick = { copyCapLink(context, cap, session.toasts) },
                        tint = CapTheme.colors.link,
                    )
                }
                CapPrimaryButton(
                    onClick = { copyCapLink(context, cap, session.toasts) },
                    modifier = Modifier.fillMaxWidth(),
                ) {
                    Icon(painterResource(CapIcons.Link), null, modifier = Modifier.size(20.dp))
                    Text(
                        stringResource(R.string.cap_action_copy_link),
                        modifier = Modifier.padding(start = 8.dp),
                        style = CapType.control,
                    )
                }
            }
            if (time != null) {
                TextButton(
                    modifier = Modifier.fillMaxWidth().heightIn(min = 56.dp),
                    onClick = {
                        copyCapLinkAt(
                            context,
                            environment.shareUrl(model.id, time),
                            time,
                            session.toasts,
                        )
                    },
                ) {
                    Icon(
                        painterResource(CapIcons.Clock),
                        null,
                        modifier = Modifier.size(20.dp),
                        tint = CapTheme.colors.link,
                    )
                    Text(
                        stringResource(R.string.cap_action_copy_link_at, CapFormat.timestamp(time)),
                        style = CapType.control.monospacedDigit(),
                        modifier = Modifier.padding(start = 8.dp),
                        color = CapTheme.colors.link,
                    )
                }
            }
            if (webUrl != null) {
                SheetRow(
                    stringResource(R.string.cap_action_share_link),
                    icon = CapIcons.Share,
                ) {
                    shareCap(context, cap)
                }
                SheetRow(
                    stringResource(R.string.cap_open_in_browser),
                    icon = CapIcons.External,
                ) {
                    openInBrowser(context, webUrl)
                }
            }
            if (owned) {
                Text(
                    stringResource(R.string.cap_share_who_can_watch),
                    modifier = Modifier.padding(top = 18.dp, bottom = 4.dp),
                    color = CapTheme.colors.onCanvasSecondary,
                    style = CapType.secondary,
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
                        style = CapType.secondary,
                    )
                    SheetRow(stringResource(R.string.cap_retry)) {
                        management.loadSharingAudience()
                    }
                } else {
                    Text(
                        stringResource(R.string.viewer_audience_loading),
                        style = CapType.bodyText,
                        color = CapTheme.colors.onCanvasSecondary,
                        modifier = Modifier.padding(vertical = 12.dp),
                    )
                }
                CapRadioRow(
                    stringResource(R.string.cap_audience_private),
                    selected = !cap.isPublic,
                    onClick = { management.setPublic(false) },
                    bottomHairline = false,
                )
                CapHairlineRow(minHeight = 60.dp, topHairline = false, bottomHairline = true) {
                    Icon(
                        painterResource(CapIcons.Lock),
                        null,
                        modifier = Modifier.padding(end = 12.dp).size(20.dp),
                    )
                    Text(
                        stringResource(R.string.cap_password_sheet_title),
                        modifier = Modifier.weight(1f),
                        style = CapType.bodyText,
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
                SheetRow(stringResource(R.string.cap_action_rename), icon = CapIcons.Edit) {
                    dialog = MoreDialog.Rename
                }
                if (detail.viewer.canDownload && !detail.viewer.isScreenshot) {
                    SheetRow(
                        stringResource(R.string.cap_action_download_to_phone),
                        icon = CapIcons.Download,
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
                SheetRow(
                    stringResource(R.string.cap_action_delete_this_cap),
                    icon = CapIcons.Delete,
                    destructive = true,
                ) {
                    dialog = MoreDialog.Delete
                }
            }
            if (!owned && detail.viewer.canDownload && !detail.viewer.isScreenshot) {
                SheetRow(
                    stringResource(R.string.cap_action_download_to_phone),
                    icon = CapIcons.Download,
                    enabled = !management.isSaving && !cap.isProcessing,
                ) {
                    management.saveToDevice(videos)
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
    @DrawableRes icon: Int? = null,
    onClick: () -> Unit,
) {
    Row(
        Modifier.fillMaxWidth()
            .heightIn(min = 56.dp)
            .clickable(enabled = enabled, role = Role.Button, onClick = onClick)
            .semantics(mergeDescendants = true) { role = Role.Button },
        verticalAlignment = Alignment.CenterVertically,
    ) {
        val tint =
            when {
                !enabled -> CapTheme.colors.onCanvasSecondary
                destructive -> MaterialTheme.colorScheme.error
                else -> CapTheme.colors.onCanvas
            }
        if (icon != null) {
            Icon(
                painterResource(icon),
                null,
                tint = tint,
                modifier = Modifier.padding(end = 12.dp).size(20.dp),
            )
        }
        Text(
            text,
            color = tint,
            style = CapType.bodyText,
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
            CapIcons.Link,
        )
    }
}
