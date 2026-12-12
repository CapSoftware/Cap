package so.cap.mobile.features.cap

import android.content.ActivityNotFoundException
import android.content.Context
import android.content.Intent
import androidx.annotation.DrawableRes
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.pulltorefresh.PullToRefreshBox
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.core.net.toUri
import kotlinx.coroutines.launch
import so.cap.kit.CapApiError
import so.cap.kit.CapDetail
import so.cap.kit.CapFormat
import so.cap.mobile.R
import so.cap.mobile.app.SessionModel
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapThumbnail
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.EmptyState
import so.cap.mobile.designsystem.InkButton
import so.cap.mobile.designsystem.LocalCapEnvironment
import so.cap.mobile.designsystem.SkeletonBlock
import so.cap.mobile.designsystem.SkeletonText
import so.cap.mobile.designsystem.monospacedDigit
import so.cap.mobile.designsystem.shimmering
import so.cap.mobile.features.cap.CapDetailModel.Content
import so.cap.mobile.features.home.shareCap

@Composable
fun CapDetailScreen(
    model: CapDetailModel,
    player: CapPlayer?,
    session: SessionModel,
    onBack: () -> Unit,
) {
    LaunchedEffect(model) { model.load() }
    Surface(modifier = Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
        Column(Modifier.fillMaxSize()) {
            DetailTopBar(model, onBack)
            when (val content = model.content) {
                Content.Loading -> LoadingContent()
                is Content.Loaded -> LoadedContent(model, player, content.detail, session)
                Content.Locked -> PasswordGate(model)
                Content.Restricted ->
                    AccessContent(
                        model,
                        R.drawable.ic_lock,
                        R.string.cap_restricted_title,
                        R.string.cap_restricted_message,
                    )
                is Content.Unavailable ->
                    if (content.error == CapApiError.NotFound) {
                        AccessContent(
                            model,
                            R.drawable.ic_videocam_off,
                            R.string.cap_not_found_title,
                            R.string.cap_not_found_message,
                        )
                    } else {
                        EmptyState(
                            icon = R.drawable.ic_wifi_off,
                            title = stringResource(R.string.cap_load_failed),
                            modifier = Modifier.padding(top = 40.dp),
                            description = content.error.description,
                            actions = {
                                InkButton(onClick = { model.retry() }) {
                                    Text(stringResource(R.string.home_try_again))
                                }
                            },
                        )
                    }
            }
        }
    }
}

@Composable
private fun DetailTopBar(model: CapDetailModel, onBack: () -> Unit) {
    val context = LocalContext.current
    Row(
        modifier =
            Modifier.fillMaxWidth()
                .safeDrawingPadding()
                .height(CapTheme.touchTarget)
                .padding(start = 12.dp, end = 12.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        IconButton(onClick = onBack, modifier = Modifier.size(CapTheme.touchTarget)) {
            Icon(
                painterResource(R.drawable.ic_cap_back),
                contentDescription = stringResource(R.string.navigate_back),
                tint = MaterialTheme.colorScheme.onSurface,
            )
        }
        Spacer(Modifier.weight(1f))
        val cap = model.detail?.cap
        if (cap != null) {
            Box(
                modifier =
                    Modifier.defaultMinSize(minWidth = CapTheme.touchTarget)
                        .height(CapTheme.touchTarget)
                        .clickable(role = Role.Button) { shareCap(context, cap) }
                        .padding(horizontal = 12.dp),
                contentAlignment = Alignment.Center,
            ) {
                Text(
                    text = stringResource(R.string.cap_action_share),
                    color = MaterialTheme.colorScheme.onSurface,
                    style = CapType.bodyStrong,
                )
            }
        }
    }
}

@Composable
private fun LoadingContent() {
    val label = stringResource(R.string.cap_loading)
    Column(
        modifier =
            Modifier.fillMaxWidth()
                .padding(horizontal = CapTheme.pageMargin)
                .clearAndSetSemantics { contentDescription = label }
                .shimmering(),
        verticalArrangement = Arrangement.spacedBy(16.dp),
    ) {
        SkeletonBlock(Modifier.fillMaxWidth().height(280.dp))
        SkeletonText("Loading this Cap title", CapType.detailTitle)
        SkeletonText("Instant, 2 hours ago, 12 views", CapType.metadata)
    }
}

@Composable
private fun AccessContent(
    model: CapDetailModel,
    @DrawableRes icon: Int,
    title: Int,
    message: Int,
) {
    val context = LocalContext.current
    val url = LocalCapEnvironment.current.shareUrl(model.id)
    EmptyState(
        icon = icon,
        title = stringResource(title),
        modifier = Modifier.padding(top = 40.dp),
        description = stringResource(message),
        actions = {
            InkButton(onClick = { openInBrowser(context, url) }) {
                Text(stringResource(R.string.cap_open_in_browser))
            }
        },
    )
}

internal fun openInBrowser(context: Context, url: String) {
    try {
        context.startActivity(Intent(Intent.ACTION_VIEW, url.toUri()))
    } catch (_: ActivityNotFoundException) {}
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun LoadedContent(
    model: CapDetailModel,
    player: CapPlayer?,
    detail: CapDetail,
    session: SessionModel,
) {
    val owned = detail.cap.isOwned(session.credentials.userId)
    val scope = rememberCoroutineScope()
    var isRefreshing by remember { mutableStateOf(false) }
    val chapters = if (detail.viewer.settings.disableChapters) emptyList() else detail.chapters
    if (
        player != null && player.isFullscreen && !player.isPictureInPicture && !model.playbackFailed
    ) {
        FullscreenPlayer(player, detail.cap.title, chapters, model.captions)
    }
    BoxWithConstraints(Modifier.fillMaxSize()) {
        val showsTimeline =
            player != null &&
                !model.playbackFailed &&
                !detail.viewer.isScreenshot &&
                !detail.viewer.overShareLimit &&
                (player.duration ?: 0.0) > 0
        val stageHeight = capPlayerStageHeight(maxWidth, maxHeight, showsTimeline)
        Column(Modifier.fillMaxSize()) {
            PlayerStage(model, player, detail, Modifier.fillMaxWidth(), stageHeight)
            if (player != null && showsTimeline) {
                PlaybackChrome(player, chapters)
            }
            PullToRefreshBox(
                isRefreshing = isRefreshing,
                onRefresh = {
                    scope.launch {
                        isRefreshing = true
                        try {
                            model.refresh().join()
                        } finally {
                            isRefreshing = false
                        }
                    }
                },
                modifier = Modifier.fillMaxWidth().weight(1f),
            ) {
                Column(
                    modifier =
                        Modifier.fillMaxSize()
                            .verticalScroll(rememberScrollState())
                            .padding(horizontal = CapTheme.pageMargin)
                            .padding(top = 10.dp, bottom = 24.dp),
                    verticalArrangement = Arrangement.spacedBy(18.dp),
                ) {
                    CapHeader(detail, owned)
                }
            }
        }
    }
}

@Composable
private fun PlaybackChrome(player: CapPlayer, chapters: List<so.cap.kit.Chapter>) {
    Column(Modifier.fillMaxWidth().padding(top = 8.dp)) {
        Row(
            modifier = Modifier.fillMaxWidth().height(48.dp).padding(start = 12.dp, end = 24.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            IconButton(onClick = player::togglePlay, modifier = Modifier.size(44.dp)) {
                Icon(
                    painterResource(
                        when {
                            player.hasEnded -> R.drawable.ic_replay
                            player.isPlaying -> R.drawable.ic_cap_pause
                            else -> R.drawable.ic_cap_play
                        }
                    ),
                    contentDescription =
                        stringResource(
                            when {
                                player.hasEnded -> R.string.player_replay
                                player.isPlaying -> R.string.player_pause
                                else -> R.string.player_play
                            }
                        ),
                    tint = MaterialTheme.colorScheme.onSurface,
                    modifier = Modifier.size(26.dp),
                )
            }
            Text(
                text = CapFormat.timestamp(player.scrubTime ?: player.currentTime),
                color = MaterialTheme.colorScheme.onSurface,
                style = CapType.largeMetric,
            )
            player.duration?.let { duration ->
                Text(
                    text =
                        stringResource(R.string.player_duration_of, CapFormat.timestamp(duration)),
                    modifier = Modifier.padding(start = 8.dp).weight(1f),
                    color = CapTheme.colors.textSecondary,
                    style = CapType.body.monospacedDigit(),
                    maxLines = 1,
                )
            } ?: Spacer(Modifier.weight(1f))
            SpeedMenu(
                player,
                enabled = true,
                contentColor = MaterialTheme.colorScheme.onSurface,
                textStyle =
                    CapType.detailTitle.copy(
                        fontSize = 24.sp,
                        lineHeight = 28.sp,
                        fontWeight = FontWeight.SemiBold,
                    ),
            )
        }
        PlayerTimeline(
            player = player,
            chapters = chapters,
            modifier = Modifier.padding(horizontal = CapTheme.pageMargin),
        )
    }
}

@Composable
private fun PlayerStage(
    model: CapDetailModel,
    player: CapPlayer?,
    detail: CapDetail,
    modifier: Modifier = Modifier,
    heightLimit: Dp = 360.dp,
) {
    BoxWithConstraints(modifier.fillMaxWidth().background(CapTheme.colors.dialFace)) {
        val stageHeight = (maxWidth * STAGE_HEIGHT_RATIO).coerceAtMost(heightLimit)
        Box(
            modifier = Modifier.fillMaxWidth().height(stageHeight),
            contentAlignment = Alignment.Center,
        ) {
            val playing = !detail.viewer.isScreenshot && !detail.viewer.overShareLimit
            if (playing && player != null && !model.playbackFailed) {
                if (!player.isFullscreen && !player.isPictureInPicture)
                    CapPlayerSurface(
                        player,
                        captions = model.captions,
                        surfaceColor = Color.Transparent,
                        compactInlineControls = true,
                    )
                return@Box
            }
            CapThumbnail(
                cap = detail.cap,
                modifier = Modifier.fillMaxSize(),
                cornerRadius = 0.dp,
                showsBadges = false,
            )
            when {
                detail.viewer.isScreenshot -> {}
                detail.viewer.overShareLimit ->
                    StageNotice(
                        R.drawable.ic_link,
                        stringResource(
                            if (detail.cap.isOwned(detail.cap.ownerId ?: "")) {
                                R.string.cap_over_share_limit_owner
                            } else {
                                R.string.cap_over_share_limit
                            }
                        ),
                    )
                detail.cap.upload != null -> {}
                model.playbackFailed ->
                    StageNotice(
                        R.drawable.ic_play_disabled,
                        stringResource(R.string.cap_playback_failed),
                    )
                else -> CircularProgressIndicator(color = MaterialTheme.colorScheme.primary)
            }
        }
    }
}

private val STAGE_HEIGHT_RATIO = 360f / 412f

internal fun capPlayerStageHeight(
    width: Dp,
    availableHeight: Dp,
    showsPlaybackChrome: Boolean,
    reservesDetailHeight: Boolean = true,
    minimumHeight: Dp = 0.dp,
): Dp {
    val designed = (width * STAGE_HEIGHT_RATIO).coerceAtMost(360.dp)
    val reserved =
        (if (reservesDetailHeight) MINIMUM_DETAIL_HEIGHT else 0.dp) +
            if (showsPlaybackChrome) PLAYBACK_CHROME_HEIGHT else 0.dp
    return minOf(designed, (availableHeight - reserved).coerceAtLeast(minimumHeight))
}

private val MINIMUM_DETAIL_HEIGHT = 96.dp
private val PLAYBACK_CHROME_HEIGHT = 92.dp

@Composable
internal fun StageNotice(@DrawableRes icon: Int, text: String) {
    Column(
        modifier =
            Modifier.padding(16.dp)
                .clip(RoundedCornerShape(18.dp))
                .background(Color.Black.copy(alpha = 0.55f))
                .padding(16.dp)
                .semantics(mergeDescendants = true) {},
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Icon(
            painterResource(icon),
            contentDescription = null,
            tint = Color.White,
            modifier = Modifier.size(28.dp),
        )
        Text(
            text = text,
            color = Color.White,
            textAlign = TextAlign.Center,
            style = CapType.footnote.copy(fontWeight = FontWeight.SemiBold),
        )
    }
}

@Composable
private fun CapHeader(detail: CapDetail, owned: Boolean) {
    val cap = detail.cap
    val secondary = CapTheme.colors.textSecondary
    Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            SelectionContainer(Modifier.weight(1f)) {
                Text(
                    text = cap.title.ifEmpty { stringResource(R.string.cap_untitled) },
                    color = MaterialTheme.colorScheme.onSurface,
                    style = CapType.detailTitle,
                )
            }
            if (owned) {
                Icon(
                    painter =
                        painterResource(
                            if (cap.isPublic) R.drawable.ic_public else R.drawable.ic_lock
                        ),
                    contentDescription =
                        stringResource(
                            if (cap.isPublic) R.string.cap_public else R.string.cap_private
                        ),
                    tint = secondary,
                    modifier = Modifier.size(16.dp),
                )
            }
        }
        Text(
            text =
                stringResource(
                    if (detail.viewer.isScreenshot) R.string.cap_kind_screenshot
                    else R.string.cap_kind_instant
                ) +
                    ", " +
                    CapFormat.relative(cap.createdAt) +
                    ", " +
                    pluralStringResource(
                        R.plurals.cap_view_count,
                        cap.viewCount,
                        CapFormat.count(cap.viewCount),
                    ),
            color = secondary,
            style = CapType.metadata,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
        val upload = cap.upload
        if (upload != null && cap.isProcessing) {
            Text(
                text = upload.statusText,
                color = secondary,
                style = CapType.small,
                modifier = Modifier.padding(top = 8.dp),
            )
        }
    }
}
