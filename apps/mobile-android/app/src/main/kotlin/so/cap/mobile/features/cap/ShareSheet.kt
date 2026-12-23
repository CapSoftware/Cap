package so.cap.mobile.features.cap

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.os.Build
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.scaleIn
import androidx.compose.animation.shrinkVertically
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import kotlin.time.Duration.Companion.seconds
import kotlinx.coroutines.delay
import so.cap.kit.CapDetail
import so.cap.kit.CapFormat
import so.cap.kit.CapSummary
import so.cap.kit.LinkAccess
import so.cap.kit.SafeUrl
import so.cap.kit.SharingAudience
import so.cap.mobile.R
import so.cap.mobile.app.ToastCenter
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapPrimaryButton
import so.cap.mobile.designsystem.CapSwitchTrack
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.LocalCapEnvironment
import so.cap.mobile.designsystem.monospacedDigit

@Composable
internal fun ShareSheet(
    model: CapDetailModel,
    player: CapPlayer?,
    detail: CapDetail,
    toasts: ToastCenter,
    onPassword: () -> Unit,
    onDismiss: () -> Unit,
) {
    val context = LocalContext.current
    val cap = detail.cap
    val management = model.management
    val videos = remember(context) { DeviceVideos(context.applicationContext) }
    LaunchedEffect(management) { if (model.isOwner) management.loadSharingAudience() }
    DetailSheet(stringResource(R.string.cap_action_share), onDismiss) {
        val link = SafeUrl.web(cap.shareUrl)
        if (link != null) LinkBlock(model, player, detail, link, toasts)
        if (model.isOwner) {
            Audience(cap, management)
            PasswordRow(cap, management, onPassword)
        }
        if (detail.viewer.canDownload && !detail.viewer.isScreenshot) {
            DownloadRow(management, enabled = !cap.isProcessing) {
                management.saveToDevice(videos)
            }
        }
    }
}

@Composable
private fun LinkBlock(
    model: CapDetailModel,
    player: CapPlayer?,
    detail: CapDetail,
    link: String,
    toasts: ToastCenter,
) {
    val context = LocalContext.current
    val environment = LocalCapEnvironment.current
    val haptics = rememberCapHaptics()
    val colors = CapTheme.colors
    val time =
        rememberSaveable(model.id.rawValue) { player?.currentTime ?: 0.0 }
            .takeIf {
                it >= 1.0 &&
                    !detail.viewer.isScreenshot &&
                    !detail.viewer.overShareLimit &&
                    !model.playbackFailed
            }
    var fromHere by rememberSaveable(model.id.rawValue) { mutableStateOf(false) }
    var copies by remember { mutableIntStateOf(0) }
    var copied by remember { mutableStateOf(false) }
    val url = if (fromHere && time != null) environment.shareUrl(model.id, time) else link
    LaunchedEffect(copies) {
        if (copies == 0) return@LaunchedEffect
        copied = true
        delay(COPIED_FOR)
        copied = false
    }
    LaunchedEffect(url) { copied = false }
    Text(
        shortLink(url),
        modifier = Modifier.padding(horizontal = MARGIN).padding(bottom = 14.dp),
        color = colors.onCanvasSecondary,
        style = CapType.reading.monospacedDigit(),
        maxLines = 1,
        overflow = TextOverflow.MiddleEllipsis,
    )
    Row(
        Modifier.fillMaxWidth().padding(horizontal = MARGIN),
        horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        CapPrimaryButton(
            onClick = {
                haptics.confirm()
                copies += 1
                copyShareLink(context, url, toasts)
            },
            modifier = Modifier.weight(1f),
        ) {
            AnimatedContent(
                copied,
                transitionSpec = {
                    (fadeIn(CapMotion.snappy()) + scaleIn(CapMotion.snappy(), 0.9f)) togetherWith
                        fadeOut(CapMotion.snappy())
                },
                contentAlignment = Alignment.Center,
                label = "copy",
            ) { done ->
                Row(
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Icon(
                        painterResource(if (done) R.drawable.ic_cap_check else R.drawable.ic_link),
                        null,
                        modifier = Modifier.size(20.dp),
                    )
                    Text(
                        stringResource(
                            if (done) R.string.cap_copied else R.string.cap_action_copy_link
                        ),
                        style = CapType.control,
                    )
                }
            }
        }
        val send = stringResource(R.string.cap_action_share_link)
        Box(
            Modifier.size(56.dp)
                .clip(RoundedCornerShape(CapTheme.actionRadius))
                .background(colors.panel)
                .clickable(role = Role.Button) { sendLink(context, detail.cap.title, url) }
                .semantics { contentDescription = send },
            contentAlignment = Alignment.Center,
        ) {
            Icon(
                painterResource(R.drawable.ic_cap_share),
                null,
                tint = colors.onCanvas,
                modifier = Modifier.size(22.dp),
            )
        }
    }
    if (time != null) {
        ChoiceSwitch(
            stringResource(R.string.cap_share_start_at, CapFormat.timestamp(time)),
            checked = fromHere,
        ) {
            haptics.detent()
            fromHere = it
        }
    }
}

@Composable
private fun Audience(cap: CapSummary, management: CapManagement) {
    val colors = CapTheme.colors
    Text(
        stringResource(R.string.cap_share_who_can_watch),
        modifier =
            Modifier.padding(start = MARGIN, end = MARGIN, top = 18.dp, bottom = 2.dp).semantics {
                heading()
            },
        color = colors.onCanvasSecondary,
        style = CapType.secondary,
    )
    Column(Modifier.selectableGroup()) {
        val audience = management.sharingAudience
        when {
            audience != null -> LinkAudience(cap, management, audience)
            management.sharingAudienceError != null ->
                Row(
                    Modifier.fillMaxWidth().padding(start = MARGIN, end = 8.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Text(
                        stringResource(R.string.cap_audience_load_failed),
                        modifier = Modifier.weight(1f),
                        color = MaterialTheme.colorScheme.error,
                        style = CapType.secondary,
                    )
                    TextLink(stringResource(R.string.cap_retry)) {
                        management.loadSharingAudience()
                    }
                }
            else ->
                Text(
                    stringResource(R.string.viewer_audience_loading),
                    modifier =
                        Modifier.heightIn(min = 52.dp)
                            .padding(horizontal = MARGIN, vertical = 14.dp),
                    color = colors.onCanvasSecondary,
                    style = CapType.bodyText,
                )
        }
        ChoiceRow(stringResource(R.string.cap_audience_private), selected = !cap.isPublic) {
            management.setPublic(false)
        }
    }
}

@Composable
private fun LinkAudience(
    cap: CapSummary,
    management: CapManagement,
    audience: SharingAudience,
) {
    val restricted = cap.isPublic && cap.linkRestricted == true
    fun open(access: LinkAccess) {
        if (audience.canOpenToAnyone) management.setAudience(isPublic = true, access)
        else management.setPublic(true)
    }
    if (!audience.hasOrganizationRestriction || audience.canOpenToAnyone) {
        ChoiceRow(
            stringResource(R.string.cap_audience_anyone),
            selected = cap.isPublic && !restricted,
        ) {
            open(LinkAccess.ANYONE)
        }
    }
    if (audience.hasOrganizationRestriction) {
        ChoiceRow(stringResource(R.string.cap_audience_organization), selected = restricted) {
            open(LinkAccess.RESTRICTED)
        }
    }
}

@Composable
private fun PasswordRow(cap: CapSummary, management: CapManagement, onPassword: () -> Unit) {
    val label = stringResource(R.string.cap_password_sheet_title)
    ChoiceSwitch(label, checked = cap.isProtected, enabled = !management.savingPassword) {
        if (it) onPassword() else management.setPassword(null)
    }
    AnimatedVisibility(
        cap.isProtected,
        enter = expandVertically(CapMotion.smooth()) + fadeIn(CapMotion.snappy()),
        exit = shrinkVertically(CapMotion.smooth()) + fadeOut(CapMotion.snappy()),
    ) {
        TextLink(
            stringResource(R.string.cap_action_change_password),
            Modifier.padding(start = MARGIN - 8.dp),
            onPassword,
        )
    }
}

@Composable
private fun DownloadRow(management: CapManagement, enabled: Boolean, onDownload: () -> Unit) {
    val progress = management.saveProgress
    ActionRow(
        text =
            when {
                !management.isSaving -> stringResource(R.string.cap_action_download_to_phone)
                progress == null -> stringResource(R.string.cap_downloading)
                else -> stringResource(R.string.cap_downloading_progress, (progress * 100).toInt())
            },
        icon = R.drawable.ic_download,
        enabled = enabled && !management.isSaving,
        onClick = onDownload,
    )
    if (management.isSaving) {
        val bar = Modifier.fillMaxWidth().padding(horizontal = MARGIN).clearAndSetSemantics {}
        if (progress == null) {
            LinearProgressIndicator(bar, color = CapTheme.colors.link)
        } else {
            LinearProgressIndicator({ progress }, bar, color = CapTheme.colors.link)
        }
    }
}

@Composable
private fun ChoiceRow(text: String, selected: Boolean, onClick: () -> Unit) {
    val colors = CapTheme.colors
    Row(
        Modifier.fillMaxWidth()
            .heightIn(min = 52.dp)
            .selectable(selected, role = Role.RadioButton, onClick = onClick)
            .padding(horizontal = MARGIN),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Text(
            text,
            modifier = Modifier.weight(1f),
            color = colors.onCanvas,
            style =
                if (selected) CapType.bodyText.copy(fontWeight = FontWeight.Medium)
                else CapType.bodyText,
        )
        Box(Modifier.size(24.dp)) {
            androidx.compose.animation.AnimatedVisibility(
                selected,
                enter = scaleIn(CapMotion.bouncy(), 0.4f) + fadeIn(CapMotion.snappy()),
                exit = fadeOut(CapMotion.snappy()),
            ) {
                Icon(painterResource(R.drawable.ic_cap_check), null, tint = colors.link)
            }
        }
    }
}

@Composable
private fun ChoiceSwitch(
    text: String,
    checked: Boolean,
    enabled: Boolean = true,
    onChange: (Boolean) -> Unit,
) {
    Row(
        Modifier.fillMaxWidth()
            .heightIn(min = 52.dp)
            .toggleable(checked, enabled = enabled, role = Role.Switch, onValueChange = onChange)
            .semantics { contentDescription = text }
            .padding(horizontal = MARGIN),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(
            text,
            modifier = Modifier.weight(1f).clearAndSetSemantics {},
            color = CapTheme.colors.onCanvas,
            style = CapType.bodyText.monospacedDigit(),
        )
        CapSwitchTrack(checked)
    }
}

@Composable
internal fun ActionRow(
    text: String,
    icon: Int,
    enabled: Boolean = true,
    onClick: () -> Unit,
) {
    val tint = if (enabled) CapTheme.colors.onCanvas else CapTheme.colors.onCanvasSecondary
    Row(
        Modifier.fillMaxWidth()
            .heightIn(min = 56.dp)
            .clickable(enabled = enabled, role = Role.Button, onClick = onClick)
            .padding(horizontal = MARGIN),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(14.dp),
    ) {
        Icon(painterResource(icon), null, tint = tint, modifier = Modifier.size(22.dp))
        Text(text, color = tint, style = CapType.bodyText.monospacedDigit())
    }
}

@Composable
private fun TextLink(text: String, modifier: Modifier = Modifier, onClick: () -> Unit) {
    Box(
        modifier
            .heightIn(min = CapTheme.touchTarget)
            .clip(RoundedCornerShape(12.dp))
            .clickable(role = Role.Button, onClick = onClick)
            .padding(horizontal = 8.dp),
        contentAlignment = Alignment.CenterStart,
    ) {
        Text(text, color = CapTheme.colors.link, style = CapType.control)
    }
}

internal fun shortLink(url: String): String =
    url.substringAfter("://").removePrefix("www.").trimEnd('/')

private fun copyShareLink(context: Context, url: String, toasts: ToastCenter) {
    context
        .getSystemService(ClipboardManager::class.java)
        .setPrimaryClip(ClipData.newPlainText(context.getString(R.string.cap_link_clip_label), url))
    if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) {
        toasts.show(context.getString(R.string.cap_link_copied), R.drawable.ic_link)
    }
}

private fun sendLink(context: Context, title: String, url: String) {
    val send =
        Intent(Intent.ACTION_SEND)
            .setType("text/plain")
            .putExtra(Intent.EXTRA_TEXT, url)
            .putExtra(Intent.EXTRA_SUBJECT, title)
            .putExtra(Intent.EXTRA_TITLE, title)
    context.startActivity(Intent.createChooser(send, null))
}

private val COPIED_FOR = 2.seconds
