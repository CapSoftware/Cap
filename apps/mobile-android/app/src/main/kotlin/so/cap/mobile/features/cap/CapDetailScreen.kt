package so.cap.mobile.features.cap

import android.content.ActivityNotFoundException
import android.content.Context
import android.content.Intent
import androidx.annotation.DrawableRes
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.isImeVisible
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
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
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.core.net.toUri
import kotlin.time.Duration.Companion.milliseconds
import kotlin.time.Duration.Companion.seconds
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import so.cap.kit.CapApiError
import so.cap.kit.CapDetail
import so.cap.kit.CapEditState
import so.cap.kit.CapFormat
import so.cap.kit.CapSummary
import so.cap.mobile.R
import so.cap.mobile.app.SessionModel
import so.cap.mobile.designsystem.CapScopeSegmentedControl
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
import so.cap.mobile.features.cap.CapDetailModel.Section

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun CapDetailScreen(
    model: CapDetailModel,
    player: CapPlayer?,
    session: SessionModel,
    onBack: () -> Unit,
    onEdit: (CapEditState) -> Unit,
    onAnalytics: (CapSummary) -> Unit,
) {
    LaunchedEffect(model) { model.load() }
    Surface(modifier = Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
        Column {
            DetailTopBar(model, onBack) {
                (model.content as? Content.Loaded)?.let {
                    CapMoreActions(
                        model,
                        player,
                        it.detail,
                        session,
                        onClose = onBack,
                        onEdit = onEdit,
                        onAnalytics = onAnalytics,
                    )
                }
            }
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
    if (model.showsEditingProRequired) {
        AlertDialog(
            onDismissRequest = { model.showsEditingProRequired = false },
            title = { Text(stringResource(R.string.editor_pro_title)) },
            text = { Text(stringResource(R.string.editor_pro_message)) },
            confirmButton = {
                TextButton(onClick = { model.showsEditingProRequired = false }) {
                    Text(stringResource(R.string.action_ok))
                }
            },
        )
    }
}

@Composable
private fun DetailTopBar(
    model: CapDetailModel,
    onBack: () -> Unit,
    actions: @Composable () -> Unit = {},
) {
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
        actions()
    }
}

@Composable
private fun LoadingContent() {
    val label = stringResource(R.string.cap_loading)
    Column(
        modifier =
            Modifier.fillMaxWidth()
                .padding(CapTheme.spacing)
                .clearAndSetSemantics { contentDescription = label }
                .shimmering(),
        verticalArrangement = Arrangement.spacedBy(16.dp),
    ) {
        SkeletonBlock(Modifier.fillMaxWidth().aspectRatio(16f / 9f))
        SkeletonText(
            "Loading this Cap title",
            CapType.title2.copy(fontWeight = FontWeight.Bold),
        )
        SkeletonText("Owner name · 2 days ago", CapType.body)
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

@OptIn(
    ExperimentalMaterial3Api::class,
    ExperimentalFoundationApi::class,
    ExperimentalLayoutApi::class,
)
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
    val current = model.currentSection
    val list = rememberLazyListState()
    val sectionsIndex = if (model.reactionsEnabled) 2 else 1
    val sectionStart = sectionsIndex + if (model.sections.size > 1) 1 else 0
    LaunchedEffect(player) {
        if (player == null) return@LaunchedEffect
        var previous = player.currentTime
        snapshotFlow { player.currentTime }
            .collect { now ->
                model.reactionsPassed(previous, now, player.isPlaying)
                previous = now
            }
    }
    var transcriptQuery by rememberSaveable(current) { mutableStateOf("") }
    LaunchedEffect(current) { if (current == Section.Transcript) model.loadTranscript() }
    LaunchedEffect(model.sectionRevealRequests) {
        if (model.sectionRevealRequests == 0) return@LaunchedEffect
        delay(REVEAL_DELAY)
        list.animateScrollToItem(sectionsIndex)
    }
    val highlighted = model.highlightedCommentId
    var revealedCommentId by remember { mutableStateOf<String?>(null) }
    LaunchedEffect(highlighted) {
        revealedCommentId = null
        val id = highlighted ?: return@LaunchedEffect
        if (model.commentsEnabled) model.section = Section.Comments
        commentItemOffset(model, id)?.let { offset ->
            list.animateScrollToItem(
                sectionStart + offset,
                -list.layoutInfo.viewportSize.height / 3,
            )
        }
        revealedCommentId = id
        delay(HIGHLIGHT_DURATION)
        model.highlightedCommentId = null
    }
    BoxWithConstraints(Modifier.fillMaxSize()) {
        val fullHeight = maxHeight
        BoxWithConstraints(Modifier.fillMaxSize().imePadding()) {
            val layout =
                if (player?.isPictureInPicture == true) CapPageLayout.Stacked
                else capPageLayout(maxWidth, fullHeight, maxHeight, WindowInsets.isImeVisible)
            val width = maxWidth
            val height = maxHeight
            val showsVideo = layout != CapPageLayout.VideoAside
            var composerFocused by remember { mutableStateOf(false) }
            LaunchedEffect(showsVideo, composerFocused) {
                if (showsVideo || !composerFocused) return@LaunchedEffect
                val reply = model.replyingTo?.id
                if (reply == null && list.firstVisibleItemIndex > 0) return@LaunchedEffect
                val target =
                    reply?.let { commentItemOffset(model, it) }?.plus(sectionStart) ?: sectionsIndex
                list.animateScrollToItem(target)
            }
            val chapters =
                if (detail.viewer.settings.disableChapters) emptyList() else detail.chapters
            if (
                player != null &&
                    player.isFullscreen &&
                    !player.isPictureInPicture &&
                    !model.playbackFailed
            ) {
                FullscreenPlayer(player, detail.cap.title, chapters, model.captions) {
                    BurstLayer(model, player.videoAspect)
                }
            }
            val stage: @Composable ColumnScope.() -> Unit = {
                val showsTimeline =
                    showsVideo &&
                        player != null &&
                        !model.playbackFailed &&
                        !detail.viewer.isScreenshot &&
                        !detail.viewer.overShareLimit &&
                        (player.duration ?: 0.0) > 0
                val stageHeight =
                    capPlayerStageHeight(
                        width,
                        height,
                        showsTimeline,
                        reservesDetailHeight = layout != CapPageLayout.SideBySide,
                        pinsTranscriptSearch =
                            layout != CapPageLayout.SideBySide &&
                                current == Section.Transcript &&
                                model.transcript is CapDetailModel.Transcript.Loaded,
                        minimumHeight =
                            if (layout == CapPageLayout.SideBySide) {
                                MINIMUM_SCROLLING_STAGE_HEIGHT
                            } else {
                                0.dp
                            },
                    )
                AnimatedVisibility(showsVideo) {
                    PlayerStage(
                        model,
                        player,
                        detail,
                        Modifier.fillMaxWidth(),
                        stageHeight,
                    )
                }
                if (player != null && showsTimeline) {
                    MarkerLayer(
                        comments = detail.comments,
                        duration = player.duration ?: 0.0,
                        onSelect = { marker ->
                            player.seek(marker.time)
                            model.markerSelected(marker)
                        },
                        modifier =
                            Modifier.padding(horizontal = CapTheme.spacing).padding(top = 6.dp),
                    )
                    PlaybackChrome(player, chapters)
                }
            }
            val feed: @Composable (Modifier) -> Unit = { modifier ->
                Column(modifier) {
                    val loadedTranscript = model.transcript as? CapDetailModel.Transcript.Loaded
                    if (current == Section.Transcript && loadedTranscript != null) {
                        TranscriptSearch(
                            model,
                            loadedTranscript.cues,
                            session.toasts,
                            transcriptQuery,
                            { transcriptQuery = it },
                            Modifier.padding(horizontal = CapTheme.spacing),
                        )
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
                        LazyColumn(
                            modifier = Modifier.fillMaxSize(),
                            state = list,
                            contentPadding = PaddingValues(top = 14.dp, bottom = 24.dp),
                            verticalArrangement = Arrangement.spacedBy(14.dp),
                        ) {
                            item(key = HEADER_KEY) {
                                Box(Modifier.padding(horizontal = CapTheme.spacing)) {
                                    CapHeader(detail, owned)
                                }
                            }
                            if (model.reactionsEnabled) {
                                item(key = REACTIONS_KEY) {
                                    ReactionBar(
                                        model,
                                        player,
                                        Modifier.padding(horizontal = CapTheme.spacing),
                                    )
                                }
                            }
                            val sections = model.sections
                            if (sections.size > 1 && current != null) {
                                stickyHeader(key = SECTIONS_KEY) {
                                    SectionPicker(model, sections, current)
                                }
                            }
                            when (current) {
                                Section.Comments ->
                                    commentsSection(model, player, revealedCommentId)
                                Section.Summary -> summarySection(model, player)
                                Section.Transcript ->
                                    transcriptSection(
                                        model,
                                        player,
                                        session.toasts,
                                        transcriptQuery,
                                    ) {
                                        transcriptQuery = it
                                    }
                                null -> {}
                            }
                        }
                    }
                    if (current == Section.Comments && model.commentsEnabled) {
                        CommentComposer(
                            model,
                            player,
                            ownerName = if (owned) null else detail.cap.ownerName,
                            onFocusChange = { composerFocused = it },
                        )
                    }
                }
            }
            if (layout == CapPageLayout.SideBySide) {
                Row(Modifier.fillMaxSize()) {
                    Column(
                        Modifier.weight(1f).fillMaxHeight().verticalScroll(rememberScrollState()),
                        content = stage,
                    )
                    feed(Modifier.weight(1f))
                }
            } else {
                Column(Modifier.fillMaxSize()) {
                    stage()
                    feed(Modifier.fillMaxWidth().weight(1f))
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

internal enum class CapPageLayout {
    Stacked,
    VideoAside,
    SideBySide,
}

internal fun capPageLayout(
    width: Dp,
    fullHeight: Dp,
    height: Dp,
    keyboardOpen: Boolean,
): CapPageLayout {
    if (width > fullHeight) return CapPageLayout.SideBySide
    if (!keyboardOpen) return CapPageLayout.Stacked
    val video = (width * STAGE_HEIGHT_RATIO).coerceAtMost(360.dp)
    val room = if (width < SMALL_PHONE_WIDTH) 260.dp else 220.dp
    return if (height >= video + room) CapPageLayout.Stacked else CapPageLayout.VideoAside
}

private val HIGHLIGHT_DURATION = 3.seconds
private val REVEAL_DELAY = 350.milliseconds
private val SMALL_PHONE_WIDTH = 390.dp

@Composable
private fun SectionPicker(model: CapDetailModel, sections: List<Section>, current: Section) {
    val count = model.threadedCommentCount
    CapScopeSegmentedControl(
        options =
            sections.map { item ->
                if (item == Section.Comments && count > 0) {
                    stringResource(R.string.cap_section_comments_count, CapFormat.count(count))
                } else {
                    stringResource(item.title)
                }
            },
        selectedIndex = sections.indexOf(current).coerceAtLeast(0),
        onSelected = { model.section = sections[it] },
        modifier =
            Modifier.fillMaxWidth()
                .background(MaterialTheme.colorScheme.background)
                .padding(horizontal = CapTheme.pageMargin),
    )
}

private const val HEADER_KEY = "header"
private const val REACTIONS_KEY = "reactions"
private const val STAGE_ASPECT = 16f / 9f
private const val SECTIONS_KEY = "sections"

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
                    ) {
                        BurstLayer(model, player.videoAspect)
                    }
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
            BurstLayer(model, STAGE_ASPECT)
        }
    }
}

private val STAGE_HEIGHT_RATIO = 360f / 412f

internal fun capPlayerStageHeight(
    width: Dp,
    availableHeight: Dp,
    showsPlaybackChrome: Boolean,
    reservesDetailHeight: Boolean = true,
    pinsTranscriptSearch: Boolean = false,
    minimumHeight: Dp = 0.dp,
): Dp {
    val designed = (width * STAGE_HEIGHT_RATIO).coerceAtMost(360.dp)
    val reserved =
        (if (reservesDetailHeight) MINIMUM_DETAIL_HEIGHT else 0.dp) +
            (if (pinsTranscriptSearch) TRANSCRIPT_SEARCH_HEIGHT else 0.dp) +
            if (showsPlaybackChrome) MARKER_LAYER_HEIGHT + PLAYBACK_CHROME_HEIGHT else 0.dp
    return minOf(designed, (availableHeight - reserved).coerceAtLeast(minimumHeight))
}

private val MINIMUM_DETAIL_HEIGHT = 96.dp
private val MINIMUM_SCROLLING_STAGE_HEIGHT = 120.dp
private val PLAYBACK_CHROME_HEIGHT = 92.dp
private val MARKER_LAYER_HEIGHT = 36.dp
private val TRANSCRIPT_SEARCH_HEIGHT = 56.dp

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
