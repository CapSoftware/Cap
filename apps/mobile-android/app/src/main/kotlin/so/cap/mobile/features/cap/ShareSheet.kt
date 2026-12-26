package so.cap.mobile.features.cap

import androidx.activity.compose.BackHandler
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.SizeTransform
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.scaleIn
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.LayoutDirection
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
import so.cap.mobile.designsystem.CapButton
import so.cap.mobile.designsystem.CapButtonSize
import so.cap.mobile.designsystem.CapButtonStyle
import so.cap.mobile.designsystem.CapChoiceRow
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapListGroup
import so.cap.mobile.designsystem.CapListRow
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapSheet
import so.cap.mobile.designsystem.CapSwitchRow
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.LocalCapEnvironment
import so.cap.mobile.designsystem.LocalImageLoader
import so.cap.mobile.designsystem.capIconSize
import so.cap.mobile.designsystem.monospacedDigit
import so.cap.mobile.designsystem.rememberCapHaptics
import so.cap.mobile.features.home.copyLink
import so.cap.mobile.features.home.shareCap

private enum class ShareStep {
    Share,
    AddPassword,
    ChangePassword,
}

/** One sheet. Setting a password is a step in it, and Cancel or Back returns to the rest. */
@Composable
internal fun ShareSheet(
    model: CapDetailModel,
    player: CapPlayer?,
    detail: CapDetail,
    onDismiss: () -> Unit,
) {
    val management = model.management
    val manages = model.isOwner && model.detail != null
    var step by rememberSaveable { mutableStateOf(ShareStep.Share) }
    val asks = step != ShareStep.Share
    val saving = asks && management.savingPassword
    val goBack = { step = ShareStep.Share }
    LaunchedEffect(management) { if (manages) management.loadSharingAudience() }
    DisposableEffect(management) {
        management.shareOpened()
        onDispose { management.shareClosed() }
    }
    LaunchedEffect(management.passwordSaved) { if (management.passwordSaved) goBack() }
    CapSheet(
        onDismiss = onDismiss,
        title =
            stringResource(
                when (step) {
                    ShareStep.Share -> R.string.cap_action_share
                    ShareStep.AddPassword -> R.string.cap_action_add_password
                    ShareStep.ChangePassword -> R.string.cap_action_change_password
                }
            ),
        dismissible = !saving,
        typing = asks,
        closeLabel = null,
        action =
            if (asks) {
                {
                    CapButton(
                        stringResource(R.string.action_cancel),
                        onClick = goBack,
                        style = CapButtonStyle.Plain,
                        size = CapButtonSize.Medium,
                        enabled = !saving,
                    )
                }
            } else null,
    ) {
        BackHandler(enabled = asks && !saving, onBack = goBack)
        AnimatedContent(
            step,
            transitionSpec = {
                fadeIn(CapMotion.snappy()) togetherWith
                    fadeOut(CapMotion.fade()) using
                    SizeTransform(clip = false) { _, _ -> CapMotion.smooth() }
            },
            label = "step",
        ) { shown ->
            Column {
                if (shown == ShareStep.Share) {
                    ShareChoices(model, player, detail, manages) { changes ->
                        management.forgetPasswordOutcome()
                        step = if (changes) ShareStep.ChangePassword else ShareStep.AddPassword
                    }
                } else {
                    PasswordStep(
                        isChange = shown == ShareStep.ChangePassword,
                        isSaving = saving,
                        problem = management.passwordProblem,
                        onSave = { management.setPassword(it) },
                    )
                }
            }
        }
    }
}

@Composable
private fun ColumnScope.ShareChoices(
    model: CapDetailModel,
    player: CapPlayer?,
    detail: CapDetail,
    manages: Boolean,
    onPassword: (changes: Boolean) -> Unit,
) {
    val context = LocalContext.current
    val cap = detail.cap
    val management = model.management
    val videos = remember(context) { DeviceVideos(context.applicationContext) }
    val images = LocalImageLoader.current
    val pictures =
        remember(context, images) {
            images?.let { DevicePictures(context.applicationContext, it) }
        }
    val notes = management.shareNotes
    val link = SafeUrl.web(cap.shareUrl)
    if (link != null) LinkBlock(model, player, detail, link)
    if (manages) {
        CapListGroup(
            Modifier.padding(top = 24.dp),
            title = stringResource(R.string.cap_share_who_can_open),
        ) {
            Audience(cap, management)
        }
        SheetProblem(notes?.sharing?.description)
        CapListGroup(Modifier.padding(top = 12.dp)) {
            CapSwitchRow(
                stringResource(R.string.cap_password_sheet_title),
                checked = cap.isProtected,
                onCheckedChange = { if (it) onPassword(false) else management.setPassword(null) },
                enabled = !management.savingPassword,
            )
            if (cap.isProtected) {
                CapListRow(
                    stringResource(R.string.cap_action_change_password),
                    onClick = { onPassword(true) },
                )
            }
        }
        SheetProblem(notes?.password?.description)
    }
    if (detail.viewer.canDownload) {
        CapListGroup(Modifier.padding(top = 12.dp)) {
            DownloadRow(management, enabled = !cap.isProcessing) {
                if (!detail.viewer.isScreenshot) management.saveToDevice(videos)
                else pictures?.let(management::saveToDevice)
            }
        }
        SheetProblem(notes?.save)
    }
}

@Composable
private fun LinkBlock(
    model: CapDetailModel,
    player: CapPlayer?,
    detail: CapDetail,
    link: String,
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
        modifier = Modifier.padding(bottom = 16.dp),
        color = colors.onCanvasSecondary,
        style = CapType.reading.monospacedDigit(),
        maxLines = 1,
        overflow = TextOverflow.MiddleEllipsis,
    )
    Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        CapButton(
            onClick = {
                haptics.confirm()
                copies += 1
                copyLink(context, url, toasts = null)
            },
            modifier = Modifier.weight(1f),
        ) {
            AnimatedContent(
                copied,
                transitionSpec = {
                    (fadeIn(CapMotion.fade()) + scaleIn(CapMotion.snappy(), 0.9f)) togetherWith
                        fadeOut(CapMotion.fade())
                },
                contentAlignment = Alignment.Center,
                label = "copy",
            ) { done ->
                Row(
                    horizontalArrangement = Arrangement.spacedBy(10.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Icon(
                        painterResource(if (done) CapIcons.Check else CapIcons.Link),
                        null,
                        modifier = Modifier.size(20.dp),
                    )
                    Text(
                        stringResource(
                            if (done) R.string.cap_copied else R.string.cap_action_copy_link
                        )
                    )
                }
            }
        }
        val send = stringResource(R.string.cap_action_share)
        Box(
            Modifier.size(56.dp)
                .clickable(role = Role.Button) {
                    shareCap(context, detail.cap.copy(shareUrl = url))
                }
                .background(colors.quietFill, RoundedCornerShape(CapTheme.actionRadius))
                .semantics { contentDescription = send },
            contentAlignment = Alignment.Center,
        ) {
            Icon(painterResource(CapIcons.Share), null, modifier = Modifier.size(24.dp))
        }
    }
    if (time != null) {
        CapListGroup(Modifier.padding(top = 12.dp)) {
            CapSwitchRow(
                stringResource(R.string.cap_share_start_at, CapFormat.timestamp(time)),
                checked = fromHere,
                onCheckedChange = { fromHere = it },
            )
        }
    }
}

@Composable
private fun Audience(cap: CapSummary, management: CapManagement) {
    val audience = management.sharingAudience
    if (audience == null && management.sharingAudienceError != null) {
        CapListRow(
            stringResource(R.string.cap_audience_load_failed),
            chevron = false,
            trailing = {
                Text(
                    stringResource(R.string.cap_retry),
                    color = CapTheme.colors.link,
                    style = CapType.control,
                )
            },
            onClick = { management.loadSharingAudience() },
        )
        return
    }
    if (audience != null) LinkAudience(cap, management, audience)
    else CapListRow(stringResource(R.string.viewer_audience_loading), enabled = false)
    CapChoiceRow(
        stringResource(R.string.cap_audience_private),
        selected = !cap.isPublic,
        onClick = { management.setPublic(false) },
    )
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
        CapChoiceRow(
            stringResource(R.string.cap_audience_anyone),
            selected = cap.isPublic && !restricted,
            onClick = { open(LinkAccess.ANYONE) },
        )
    }
    if (audience.hasOrganizationRestriction) {
        CapChoiceRow(
            stringResource(R.string.cap_audience_organization),
            selected = restricted,
            onClick = { open(LinkAccess.RESTRICTED) },
        )
    }
}

@Composable
private fun DownloadRow(management: CapManagement, enabled: Boolean, onDownload: () -> Unit) {
    val saving = management.isSaving
    val saved = management.shareNotes?.isSaved == true
    val fill = CapTheme.colors.link.copy(alpha = 0.14f)
    CapListRow(
        stringResource(
            when {
                saving -> R.string.cap_downloading
                saved -> R.string.cap_saved_to_phone
                else -> R.string.cap_action_save_to_phone
            }
        ),
        modifier =
            Modifier.semantics { if (saved) liveRegion = LiveRegionMode.Polite }
                .drawBehind {
                    if (!management.isSaving) return@drawBehind
                    val done = (management.saveProgress ?: 0f) * size.width
                    val left = if (layoutDirection == LayoutDirection.Rtl) size.width - done else 0f
                    drawRect(fill, Offset(left, 0f), Size(done, size.height))
                },
        value =
            management.saveProgress
                ?.takeIf { saving }
                ?.let {
                    stringResource(R.string.cap_download_percent, (it * 100).toInt())
                },
        enabled = enabled && !saving,
        chevron = false,
        onClick = onDownload,
        trailing =
            if (saving) null
            else {
                {
                    Icon(
                        painterResource(if (saved) CapIcons.Check else CapIcons.Download),
                        contentDescription = null,
                        modifier = Modifier.size(capIconSize(22.dp)),
                        tint = CapTheme.colors.onCanvasSecondary,
                    )
                }
            },
    )
}

internal fun shortLink(url: String): String =
    url.substringAfter("://").removePrefix("www.").trimEnd('/')

private val COPIED_FOR = 2.seconds
