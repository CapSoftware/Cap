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
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.IconButtonDefaults
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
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
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.core.net.toUri
import coil3.compose.AsyncImage
import coil3.request.ImageRequest
import kotlinx.coroutines.launch
import so.cap.kit.CapApiError
import so.cap.kit.CapDetail
import so.cap.kit.CapFormat
import so.cap.kit.SafeUrl
import so.cap.mobile.R
import so.cap.mobile.app.SessionModel
import so.cap.mobile.designsystem.CapIconButton
import so.cap.mobile.designsystem.CapPrimaryButton
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapThumbnail
import so.cap.mobile.designsystem.CapTopBar
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.LocalCapEnvironment
import so.cap.mobile.designsystem.LocalImageLoader
import so.cap.mobile.designsystem.monospacedDigit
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
    Surface(modifier = Modifier.fillMaxSize(), color = CapTheme.colors.canvas) {
        Column(
            Modifier.fillMaxSize()
                .windowInsetsPadding(WindowInsets.safeDrawing.only(WindowInsetsSides.Horizontal))
                .navigationBarsPadding()
        ) {
            DetailTopBar(model, onBack)
            when (val content = model.content) {
                Content.Loading ->
                    ViewerMessage(
                        R.drawable.ic_link,
                        stringResource(R.string.cap_loading),
                    ) {
                        CircularProgressIndicator(color = CapTheme.colors.viewerFocus)
                    }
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
                        ViewerMessage(
                            icon = R.drawable.ic_wifi_off,
                            title = stringResource(R.string.cap_load_failed),
                            description = content.error.description,
                            actions = {
                                CapPrimaryButton(onClick = { model.retry() }) {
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
private fun DetailTopBar(
    model: CapDetailModel,
    onBack: () -> Unit,
) {
    val context = LocalContext.current
    CapTopBar(
        modifier =
            Modifier.fillMaxWidth()
                .background(CapTheme.colors.viewer)
                .windowInsetsPadding(WindowInsets.safeDrawing.only(WindowInsetsSides.Top))
                .background(CapTheme.colors.viewer),
        navigation = {
            CapIconButton(
                R.drawable.ic_arrow_back,
                stringResource(R.string.navigate_back),
                onClick = onBack,
                tint = Color.White,
            )
        },
        actions = {
            model.detail?.cap?.let { cap ->
                Text(
                    text = stringResource(R.string.cap_action_share),
                    color = Color.White,
                    style = CapType.control,
                    modifier =
                        Modifier.defaultMinSize(CapTheme.touchTarget, CapTheme.touchTarget)
                            .clickable(role = Role.Button) { shareCap(context, cap) }
                            .padding(horizontal = 12.dp, vertical = 13.dp),
                )
            }
        },
    )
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
    ViewerMessage(
        icon = icon,
        title = stringResource(title),
        description = stringResource(message),
        actions = {
            CapPrimaryButton(onClick = { openInBrowser(context, url) }) {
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
    val refresh: () -> Unit = {
        scope.launch {
            isRefreshing = true
            try {
                model.refresh().join()
            } finally {
                isRefreshing = false
            }
        }
    }
    val chapters = if (detail.viewer.settings.disableChapters) emptyList() else detail.chapters
    val playable = player?.takeUnless {
        model.playbackFailed || detail.viewer.isScreenshot || detail.viewer.overShareLimit
    }
    LaunchedEffect(player, playable) {
        if (player != null && playable == null) {
            player.isFullscreen = false
            player.player.pause()
        }
    }
    if (playable != null && playable.isFullscreen && !playable.isPictureInPicture) {
        FullscreenPlayer(playable, detail.cap.title, chapters, model.captions)
    }
    BoxWithConstraints(Modifier.fillMaxSize()) {
        val height = maxHeight
        val stageHeight = capPlayerStageHeight(maxWidth, height, playable != null)
        val available = (height - MINIMUM_DETAIL_HEIGHT).coerceAtLeast(height / 2)
        val compactHeight =
            if (playable != null) scrollingStageHeight(stageHeight, available) else null
        val scrollPage = compactHeight != null
        val page = if (scrollPage) Modifier.verticalScroll(rememberScrollState()) else Modifier
        val controls =
            if (scrollPage) Modifier
            else Modifier.heightIn(max = available).verticalScroll(rememberScrollState())
        PullToRefreshBox(
            isRefreshing = scrollPage && isRefreshing,
            onRefresh = refresh,
            enabled = scrollPage,
        ) {
            Column(Modifier.fillMaxSize().then(page)) {
                Column(Modifier.fillMaxWidth().then(controls)) {
                    PlayerStage(
                        model,
                        playable,
                        detail,
                        Modifier.fillMaxWidth(),
                        compactHeight ?: stageHeight,
                    )
                    if (playable != null) {
                        PlaybackChrome(playable, chapters, model.captions != null)
                    }
                }
                val details = if (scrollPage) Modifier.height(height) else Modifier.weight(1f)
                PullToRefreshBox(
                    isRefreshing = !scrollPage && isRefreshing,
                    onRefresh = refresh,
                    enabled = !scrollPage,
                    modifier = Modifier.fillMaxWidth().then(details),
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
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun PlaybackChrome(
    player: CapPlayer,
    chapters: List<so.cap.kit.Chapter>,
    captionsAvailable: Boolean,
) {
    Column(
        Modifier.fillMaxWidth()
            .background(CapTheme.colors.viewer)
            .padding(horizontal = CapTheme.compactMargin, vertical = PLAYBACK_PADDING)
    ) {
        FlowRow(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.SpaceBetween,
        ) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                val playing = player.isPlaying || player.isBuffering
                IconButton(
                    onClick = player::togglePlay,
                    modifier =
                        Modifier.size(CapTheme.touchTarget).background(Color.White, CircleShape),
                    colors =
                        IconButtonDefaults.iconButtonColors(contentColor = CapTheme.colors.viewer),
                ) {
                    Icon(
                        painterResource(
                            when {
                                player.hasEnded -> R.drawable.ic_replay
                                playing -> R.drawable.ic_cap_pause
                                else -> R.drawable.ic_cap_play
                            }
                        ),
                        contentDescription =
                            stringResource(
                                when {
                                    player.hasEnded -> R.string.player_replay
                                    playing -> R.string.player_pause
                                    else -> R.string.player_play
                                }
                            ),
                        modifier = Modifier.size(24.dp),
                    )
                }
                FlowRow(
                    modifier = Modifier.padding(start = 10.dp),
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    Text(
                        CapFormat.timestamp(player.scrubTime ?: player.currentTime),
                        color = Color.White,
                        style =
                            if (LocalDensity.current.fontScale >= 1.5f) {
                                CapType.control.monospacedDigit()
                            } else CapType.mediaTime,
                        modifier = Modifier.align(Alignment.CenterVertically),
                    )
                    player.duration?.let {
                        Text(
                            stringResource(R.string.player_duration_of, CapFormat.timestamp(it)),
                            color = Color.White.copy(alpha = 0.76f),
                            style = CapType.bodyText.monospacedDigit(),
                            modifier = Modifier.align(Alignment.CenterVertically),
                        )
                    }
                }
            }
            FlowRow {
                SpeedMenu(player, enabled = true, textStyle = CapType.control.monospacedDigit())
                if (captionsAvailable) CaptionButton(player, enabled = true)
                ScreenModeButtons(player, enabled = true)
            }
        }
        if ((player.duration ?: 0.0) > 0) {
            PlayerTimeline(player, chapters)
        }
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
    BoxWithConstraints(modifier.fillMaxWidth().background(CapTheme.colors.viewer)) {
        val stageHeight = (maxWidth * 0.76f).coerceAtMost(heightLimit)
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
            when {
                detail.viewer.overShareLimit ->
                    StageNotice(
                        R.drawable.ic_link,
                        stringResource(
                            if (model.isOwner) R.string.cap_over_share_limit_owner
                            else R.string.cap_over_share_limit
                        ),
                    )
                detail.viewer.isScreenshot -> ScreenshotPreview(detail)
                model.playbackFailed -> {
                    val scope = rememberCoroutineScope()
                    var retrying by remember { mutableStateOf(false) }
                    Column(
                        Modifier.fillMaxWidth().verticalScroll(rememberScrollState()),
                        horizontalAlignment = Alignment.CenterHorizontally,
                    ) {
                        StageNotice(
                            R.drawable.ic_play_disabled,
                            stringResource(R.string.cap_playback_failed),
                        )
                        TextButton(
                            onClick = {
                                scope.launch {
                                    retrying = true
                                    try {
                                        model.refresh().join()
                                    } finally {
                                        retrying = false
                                    }
                                }
                            },
                            enabled = !retrying,
                        ) {
                            Text(
                                stringResource(R.string.home_try_again),
                                style = CapType.control,
                                color = CapTheme.colors.viewerFocus,
                            )
                        }
                    }
                }
                detail.cap.upload != null ->
                    CapThumbnail(
                        cap = detail.cap,
                        modifier = Modifier.fillMaxSize(),
                        cornerRadius = 0.dp,
                        showsBadges = false,
                    )
                detail.cap.isProcessing ->
                    StageNotice(R.drawable.ic_link, stringResource(R.string.viewer_processing))
                else -> CircularProgressIndicator(color = CapTheme.colors.viewerFocus)
            }
        }
    }
}

@Composable
private fun ScreenshotPreview(detail: CapDetail) {
    val cap = detail.cap
    val context = LocalContext.current
    val loader = LocalImageLoader.current
    val url = SafeUrl.media(cap.thumbnailUrl, LocalCapEnvironment.current)
    var failed by remember(url, cap.updatedAt) { mutableStateOf(false) }
    if (loader == null || url == null || failed) {
        val webUrl = SafeUrl.web(cap.shareUrl)
        if (webUrl != null) {
            TextButton(onClick = { openInBrowser(context, webUrl) }) {
                Text(
                    stringResource(R.string.cap_open_in_browser),
                    color = CapTheme.colors.viewerFocus,
                )
            }
        } else StageNotice(R.drawable.ic_link, stringResource(R.string.cap_load_failed))
        return
    }
    val key = cap.thumbnailCacheKey ?: "cap-thumbnail:${cap.id}:${cap.updatedAt.toEpochMilli()}"
    AsyncImage(
        model =
            remember(url, key, context) {
                ImageRequest.Builder(context)
                    .data(url)
                    .memoryCacheKey(key)
                    .diskCacheKey(key)
                    .build()
            },
        contentDescription = cap.title.ifBlank { stringResource(R.string.cap_kind_screenshot) },
        imageLoader = loader,
        modifier = Modifier.fillMaxSize(),
        contentScale = ContentScale.Fit,
        onError = { failed = true },
    )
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

internal fun scrollingStageHeight(stageHeight: Dp, viewportHeight: Dp): Dp? {
    val minimumViewport = MINIMUM_STACKED_STAGE_HEIGHT + PLAYBACK_PADDING + CapTheme.touchTarget
    if (stageHeight >= MINIMUM_STACKED_STAGE_HEIGHT && viewportHeight >= minimumViewport)
        return null
    return MINIMUM_STACKED_STAGE_HEIGHT
}

private val MINIMUM_STACKED_STAGE_HEIGHT = 96.dp
private val PLAYBACK_PADDING = 8.dp
private val MINIMUM_DETAIL_HEIGHT = 96.dp
private val PLAYBACK_CHROME_HEIGHT = 92.dp

@Composable
internal fun StageNotice(@DrawableRes icon: Int, text: String) {
    Column(
        modifier =
            Modifier.padding(16.dp)
                .clip(RoundedCornerShape(16.dp))
                .background(CapTheme.colors.tray)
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
            style = CapType.control,
        )
    }
}

@Composable
private fun CapHeader(detail: CapDetail, owned: Boolean) {
    val cap = detail.cap
    val secondary = CapTheme.colors.onCanvasSecondary
    Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            SelectionContainer(Modifier.weight(1f)) {
                Text(
                    text = cap.title.ifEmpty { stringResource(R.string.cap_untitled) },
                    color = CapTheme.colors.onCanvas,
                    style = CapType.panelHeading,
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
                (if (owned) stringResource(R.string.viewer_you)
                else
                    cap.ownerName.takeIf { it.isNotBlank() }
                        ?: stringResource(
                            if (detail.viewer.isScreenshot) R.string.cap_kind_screenshot
                            else R.string.cap_kind_instant
                        )) +
                    " · " +
                    CapFormat.relative(cap.createdAt) +
                    " · " +
                    pluralStringResource(
                        R.plurals.cap_view_count,
                        cap.viewCount,
                        CapFormat.count(cap.viewCount),
                    ),
            color = secondary,
            style = CapType.secondary,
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
