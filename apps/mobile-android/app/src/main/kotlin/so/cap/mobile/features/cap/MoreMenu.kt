package so.cap.mobile.features.cap

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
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
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.unit.dp
import so.cap.kit.CapDetail
import so.cap.kit.CapEditState
import so.cap.kit.CapSummary
import so.cap.kit.SafeUrl
import so.cap.mobile.R
import so.cap.mobile.app.SessionModel
import so.cap.mobile.designsystem.CapIconButton
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.openInBrowser
import so.cap.mobile.features.home.DeleteCapDialog

private enum class DetailDialog {
    Rename,
    Password,
    Delete,
    Report,
    Block,
}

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
    var sharing by rememberSaveable { mutableStateOf(false) }
    var dialog by rememberSaveable { mutableStateOf<DetailDialog?>(null) }
    val isGone = management.isGone
    LaunchedEffect(isGone) { if (isGone) onClose() }
    Row(
        modifier =
            Modifier.heightIn(min = CapTheme.touchTarget)
                .clip(CircleShape)
                .clickable(role = Role.Button) { sharing = true }
                .padding(horizontal = 12.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Icon(
            painterResource(R.drawable.ic_cap_share),
            null,
            tint = Color.White,
            modifier = Modifier.size(20.dp),
        )
        Text(
            stringResource(R.string.cap_action_share),
            color = Color.White,
            style = CapType.control,
        )
    }
    MoreMenu(model, player, detail, onEdit, onAnalytics) { dialog = it }
    if (sharing) {
        ShareSheet(
            model,
            player,
            detail,
            session.toasts,
            onPassword = {
                management.forgetPasswordSaved()
                dialog = DetailDialog.Password
            },
            onDismiss = { sharing = false },
        )
    }
    dialog?.let { DetailDialogs(it, model, detail.cap) { dialog = null } }
}

@Composable
private fun MoreMenu(
    model: CapDetailModel,
    player: CapPlayer?,
    detail: CapDetail,
    onEdit: (CapEditState) -> Unit,
    onAnalytics: (CapSummary) -> Unit,
    onDialog: (DetailDialog) -> Unit,
) {
    val context = LocalContext.current
    val cap = detail.cap
    val link = SafeUrl.web(cap.shareUrl)
    var open by remember { mutableStateOf(false) }

    @Composable
    fun Item(
        text: Int,
        icon: Int,
        enabled: Boolean = true,
        destructive: Boolean = false,
        onClick: () -> Unit,
    ) {
        val tint =
            when {
                !enabled -> CapTheme.colors.onCanvasSecondary
                destructive -> MaterialTheme.colorScheme.error
                else -> CapTheme.colors.onCanvas
            }
        DropdownMenuItem(
            text = { Text(stringResource(text), color = tint, style = CapType.bodyText) },
            leadingIcon = {
                Icon(painterResource(icon), null, tint = tint, modifier = Modifier.size(20.dp))
            },
            enabled = enabled,
            onClick = {
                open = false
                onClick()
            },
        )
    }

    Box {
        CapIconButton(
            R.drawable.ic_more_horiz,
            stringResource(R.string.cap_more),
            onClick = { open = true },
            tint = Color.White,
        )
        DropdownMenu(expanded = open, onDismissRequest = { open = false }) {
            if (model.isOwner) {
                if (!detail.viewer.isScreenshot) {
                    Item(
                        R.string.cap_action_edit,
                        R.drawable.ic_content_cut,
                        enabled = !cap.isProcessing && !model.isOpeningEditor,
                    ) {
                        player?.player?.pause()
                        model.openEditor(onEdit)
                    }
                }
                Item(R.string.cap_action_rename, R.drawable.ic_cap_edit) {
                    onDialog(DetailDialog.Rename)
                }
                Item(R.string.cap_action_analytics, R.drawable.ic_monitoring) { onAnalytics(cap) }
            }
            if (link != null) {
                Item(R.string.cap_open_in_browser, R.drawable.ic_open_in_new) {
                    openInBrowser(context, link)
                }
            }
            if (model.isOwner) {
                Item(
                    R.string.cap_action_delete_this_cap,
                    R.drawable.ic_delete,
                    destructive = true,
                ) {
                    onDialog(DetailDialog.Delete)
                }
            } else {
                Item(R.string.cap_action_report, R.drawable.ic_flag) {
                    onDialog(DetailDialog.Report)
                }
                if (cap.ownerId != null) {
                    Item(
                        R.string.cap_action_block_owner,
                        R.drawable.ic_back_hand,
                        destructive = true,
                    ) {
                        onDialog(DetailDialog.Block)
                    }
                }
            }
        }
    }
}

@Composable
private fun DetailDialogs(
    dialog: DetailDialog,
    model: CapDetailModel,
    cap: CapSummary,
    onDone: () -> Unit,
) {
    val management = model.management
    when (dialog) {
        DetailDialog.Rename ->
            RenameDialog(
                title = cap.title,
                onSave = {
                    onDone()
                    management.rename(it)
                },
                onDismiss = onDone,
            )
        DetailDialog.Password -> {
            LaunchedEffect(management.passwordSaved) {
                if (management.passwordSaved) {
                    management.forgetPasswordSaved()
                    onDone()
                }
            }
            PasswordSheet(
                isProtected = cap.isProtected,
                isSaving = management.savingPassword,
                onSave = { management.setPassword(it) },
                onDismiss = onDone,
            )
        }
        DetailDialog.Delete ->
            DeleteCapDialog(
                cap = cap,
                onConfirm = {
                    onDone()
                    management.delete()
                },
                onDismiss = onDone,
            )
        DetailDialog.Report ->
            ReportDialog(
                onReport = {
                    onDone()
                    management.report(it)
                },
                onDismiss = onDone,
            )
        DetailDialog.Block ->
            BlockDialog(
                ownerName = cap.ownerName,
                onBlock = {
                    onDone()
                    management.blockOwner()
                },
                onDismiss = onDone,
            )
    }
}
