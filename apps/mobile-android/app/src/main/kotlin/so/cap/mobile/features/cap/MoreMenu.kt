package so.cap.mobile.features.cap

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.size
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import so.cap.kit.CapDetail
import so.cap.kit.CapEditState
import so.cap.kit.CapSummary
import so.cap.kit.SafeUrl
import so.cap.mobile.R
import so.cap.mobile.app.SessionModel
import so.cap.mobile.designsystem.CapButton
import so.cap.mobile.designsystem.CapButtonSize
import so.cap.mobile.designsystem.CapButtonStyle
import so.cap.mobile.designsystem.CapIconButton
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapMenu
import so.cap.mobile.designsystem.CapMenuDivider
import so.cap.mobile.designsystem.CapMenuItem
import so.cap.mobile.designsystem.CapTheme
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
    ShareButton { sharing = true }
    MoreMenu(model, player, detail, onEdit, onAnalytics) { dialog = it }
    // The buttons sit on the video's dark bar. What they open belongs to the page.
    CapTheme {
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
        if (dialog == DetailDialog.Rename && player != null) PausedMeanwhile(player)
        dialog?.let { DetailDialogs(it, model, detail.cap) { dialog = null } }
    }
}

@Composable
private fun PausedMeanwhile(player: CapPlayer) {
    DisposableEffect(player) {
        val wasPlaying = player.wantsToPlay && !player.hasEnded
        if (wasPlaying) player.player.pause()
        onDispose { if (wasPlaying) player.player.play() }
    }
}

@Composable
private fun ShareButton(onClick: () -> Unit) {
    CapButton(
        onClick = onClick,
        style = CapButtonStyle.Plain,
        size = CapButtonSize.Medium,
    ) {
        Icon(
            painterResource(CapIcons.Share),
            null,
            tint = Color.White,
            modifier = Modifier.size(20.dp),
        )
        Text(stringResource(R.string.cap_action_share), color = Color.White)
    }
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
    val canChange = model.detail != null
    var open by remember { mutableStateOf(false) }

    @Composable
    fun Item(text: Int, icon: Int, enabled: Boolean = true, onClick: () -> Unit) {
        CapMenuItem(
            stringResource(text),
            onClick = {
                open = false
                onClick()
            },
            icon = icon,
            enabled = enabled,
        )
    }

    Box {
        CapIconButton(
            CapIcons.More,
            stringResource(R.string.cap_more),
            onClick = { open = true },
            tint = Color.White,
        )
        CapTheme {
            CapMenu(expanded = open, onDismiss = { open = false }) {
                if (model.isOwner) {
                    if (!detail.viewer.isScreenshot) {
                        Item(
                            R.string.cap_action_edit,
                            CapIcons.Trim,
                            enabled = canChange && !cap.isProcessing && !model.isOpeningEditor,
                        ) {
                            player?.player?.pause()
                            model.openEditor(onEdit)
                        }
                    }
                    Item(
                        R.string.cap_action_rename,
                        CapIcons.Edit,
                        enabled = canChange,
                    ) {
                        onDialog(DetailDialog.Rename)
                    }
                    Item(R.string.cap_action_analytics, CapIcons.Chart) { onAnalytics(cap) }
                }
                if (link != null) {
                    Item(R.string.cap_open_in_browser, CapIcons.External) {
                        openInBrowser(context, link)
                    }
                }
                CapMenuDivider()
                if (model.isOwner) {
                    Item(R.string.cap_action_delete_this_cap, CapIcons.Delete, canChange) {
                        onDialog(DetailDialog.Delete)
                    }
                } else {
                    Item(R.string.cap_action_report, CapIcons.Flag, canChange) {
                        onDialog(DetailDialog.Report)
                    }
                    if (cap.ownerId != null) {
                        Item(R.string.cap_action_block_owner, CapIcons.Block, canChange) {
                            onDialog(DetailDialog.Block)
                        }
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
