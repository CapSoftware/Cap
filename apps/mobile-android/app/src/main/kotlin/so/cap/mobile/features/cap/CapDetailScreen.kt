package so.cap.mobile.features.cap

import androidx.annotation.DrawableRes
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.background
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.isImeVisible
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.layout.windowInsetsTopHeight
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.foundation.text.input.setTextAndPlaceCursorAtEnd
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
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
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalWindowInfo
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import coil3.compose.AsyncImage
import coil3.request.ImageRequest
import kotlin.time.Duration.Companion.seconds
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import so.cap.kit.CapApiError
import so.cap.kit.CapDetail
import so.cap.kit.CapEditState
import so.cap.kit.CapFormat
import so.cap.kit.CapSummary
import so.cap.kit.SafeUrl
import so.cap.mobile.R
import so.cap.mobile.app.SessionModel
import so.cap.mobile.designsystem.CapHairline
import so.cap.mobile.designsystem.CapIconButton
import so.cap.mobile.designsystem.CapPrimaryButton
import so.cap.mobile.designsystem.CapScopeSegmentedControl
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapThumbnail
import so.cap.mobile.designsystem.CapTopBar
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.LocalCapEnvironment
import so.cap.mobile.designsystem.LocalImageLoader
import so.cap.mobile.designsystem.monospacedDigit
import so.cap.mobile.designsystem.openInBrowser
import so.cap.mobile.features.cap.CapDetailModel.Content
import so.cap.mobile.features.cap.CapDetailModel.Section
import so.cap.mobile.features.home.LocalCapSelection

@OptIn(ExperimentalMaterial3Api::class, ExperimentalLayoutApi::class)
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
    val isPaneRoot = LocalCapSelection.current?.selected == model.id.rawValue
    var composerFocused by
        remember(model, model.content is Content.Loaded) { mutableStateOf(false) }
    val hideToolbar =
        composerFocused &&
            model.currentSection == Section.Comments &&
            WindowInsets.isImeVisible &&
            needsComposerSpace(safeWindowHeight())
    Surface(modifier = Modifier.fillMaxSize(), color = CapTheme.colors.canvas) {
        Column(
            Modifier.fillMaxSize()
                .windowInsetsPadding(WindowInsets.safeDrawing.only(WindowInsetsSides.Horizontal))
                .navigationBarsPadding()
        ) {
            if (hideToolbar)
                Spacer(
                    Modifier.fillMaxWidth()
                        .background(
                            if (isPaneRoot) CapTheme.colors.canvas else CapTheme.colors.viewer
                        )
                        .windowInsetsTopHeight(WindowInsets.safeDrawing)
                )
            else
                DetailTopBar(onBack, showBack = !isPaneRoot) {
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
                Content.Loading ->
                    ViewerMessage(
                        R.drawable.ic_link,
                        stringResource(R.string.cap_loading),
                    ) {
                        CircularProgressIndicator(color = CapTheme.colors.viewerFocus)
                    }
                is Content.Loaded ->
                    LoadedContent(
                        model,
                        player,
                        content.detail,
                        session,
                        composerFocused = composerFocused,
                        onComposerFocusChange = { composerFocused = it },
                        hideToolbar = hideToolbar,
                        inLibraryPane = LocalCapSelection.current != null,
                    )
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
    onBack: () -> Unit,
    showBack: Boolean,
    actions: @Composable () -> Unit = {},
) {
    CapTopBar(
        modifier =
            Modifier.fillMaxWidth()
                .background(if (showBack) CapTheme.colors.viewer else CapTheme.colors.canvas)
                .windowInsetsPadding(WindowInsets.safeDrawing.only(WindowInsetsSides.Top))
                .background(CapTheme.colors.viewer),
        navigation = {
            if (showBack) {
                CapIconButton(
                    R.drawable.ic_arrow_back,
                    stringResource(R.string.navigate_back),
                    onClick = onBack,
                    tint = Color.White,
                )
            } else {
                CapIconButton(
                    R.drawable.ic_close,
                    stringResource(R.string.viewer_close_detail),
                    onClick = onBack,
                    tint = Color.White,
                )
            }
        },
        actions = { actions() },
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
    composerFocused: Boolean,
    onComposerFocusChange: (Boolean) -> Unit,
    hideToolbar: Boolean,
    inLibraryPane: Boolean = false,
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
    val current = model.currentSection
    val reading = current == Section.Transcript || current == Section.Summary
    val commentsList = rememberLazyListState()
    val transcriptList = rememberLazyListState()
    val summaryList = rememberLazyListState()
    val list =
        when (current) {
            Section.Transcript -> transcriptList
            Section.Summary -> summaryList
            else -> commentsList
        }
    var followedComment by
        rememberSaveable(model.id.rawValue, model.target.commentId) {
            mutableStateOf(false)
        }
    LaunchedEffect(model, player) {
        val target = model.target.commentId ?: return@LaunchedEffect
        if (
            followedComment ||
                model.target.startTime != null ||
                !model.commentsEnabled ||
                model.isScreenshot ||
                model.playbackFailed ||
                detail.viewer.overShareLimit ||
                player == null
        )
            return@LaunchedEffect
        followedComment = true
        val thread =
            model.threads.firstOrNull {
                it.id == target || it.replies.any { reply -> reply.id == target }
            }
        thread?.root?.timestamp?.let { player.seek(it, play = false) }
    }
    LaunchedEffect(player) {
        if (player == null) return@LaunchedEffect
        var previous = player.currentTime
        snapshotFlow { player.currentTime }
            .collect { now ->
                model.reactionsPassed(previous, now, player.isPlaying)
                previous = now
            }
    }
    val transcriptField =
        rememberSaveable(current, saver = TextFieldState.Saver) { TextFieldState() }
    val transcriptQuery = transcriptField.text.toString()
    LaunchedEffect(current) { if (current == Section.Transcript) model.loadTranscript() }
    LaunchedEffect(model.sectionRevealRequests, transcriptQuery) {
        if (model.sectionRevealRequests != 0 && current == Section.Transcript) {
            transcriptList.scrollToItem(0)
        }
    }
    val highlighted = model.highlightedCommentId
    val missingComment = stringResource(R.string.viewer_comment_unavailable)
    var revealedCommentId by remember { mutableStateOf<String?>(null) }
    BoxWithConstraints(Modifier.fillMaxSize()) {
        val fullHeight =
            if (hideToolbar) (maxHeight - DETAIL_BAR_HEIGHT).coerceAtLeast(0.dp) else maxHeight
        val widePane = inLibraryPane && maxWidth >= 600.dp
        val hasTabs = model.sections.size > 1
        val reactionMenu = widePane && hasTabs && model.commentsEnabled && model.reactionsEnabled
        val inlineReactions = model.reactionsEnabled && !reactionMenu
        val showCounts = inlineReactions && model.reactionCounts.isNotEmpty()
        LaunchedEffect(highlighted, widePane) {
            revealedCommentId = null
            val id = highlighted ?: return@LaunchedEffect
            val offset = if (model.commentsEnabled) commentThreadIndex(model, id) else null
            if (offset == null) {
                model.highlightedCommentId = null
                if (id == model.target.commentId)
                    session.toasts.show(missingComment, R.drawable.ic_forum)
                return@LaunchedEffect
            }
            model.section = Section.Comments
            val firstThread = 1 + listOf(inlineReactions, hasTabs, showCounts).count { it }
            commentsList.animateScrollToItem(
                firstThread + offset,
                -commentsList.layoutInfo.viewportSize.height / 3,
            )
            revealedCommentId = id
            delay(HIGHLIGHT_DURATION)
            model.highlightedCommentId = null
        }
        BoxWithConstraints(Modifier.fillMaxSize().imePadding()) {
            val layout =
                if (player?.isPictureInPicture == true) CapPageLayout.Stacked
                else
                    capPageLayout(
                        maxWidth,
                        fullHeight,
                        maxHeight,
                        WindowInsets.isImeVisible,
                        inLibraryPane = inLibraryPane,
                    )
            val width = maxWidth
            val height = maxHeight
            val showsVideo = layout != CapPageLayout.VideoAside
            val aside =
                !showsVideo &&
                    composerFocused &&
                    current == Section.Comments &&
                    model.replyingTo != null &&
                    height >= 168.dp
            val chapters =
                if (detail.viewer.settings.disableChapters) emptyList() else detail.chapters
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
                FullscreenPlayer(playable, detail.cap.title, chapters, model.captions) {
                    BurstLayer(model, playable.videoAspect)
                }
            }
            val sideBySide = layout == CapPageLayout.SideBySide
            val retainOutput =
                !showsVideo && !aside && current == Section.Comments && playable != null
            val stageSpace = if (retainOutput) fullHeight else height
            val maxStage =
                capStageLimit(
                    width,
                    stageSpace,
                    LocalDensity.current.fontScale,
                    current == Section.Comments,
                    widePane,
                )
            val showsTimeline = (playable?.duration ?: 0.0) > 0
            val limit =
                capPlayerStageHeight(
                    width,
                    stageSpace,
                    showsTimeline,
                    reservesDetailHeight = !sideBySide,
                    pinsTranscriptSearch =
                        !sideBySide &&
                            current == Section.Transcript &&
                            model.transcript is CapDetailModel.Transcript.Loaded,
                    minimumHeight = if (sideBySide) MINIMUM_SCROLLING_STAGE_HEIGHT else 0.dp,
                )
            val compactHeight =
                if (sideBySide || playable == null) null else scrollingStageHeight(limit, maxStage)
            val scrollPage = compactHeight != null && showsVideo
            val stage: @Composable ColumnScope.() -> Unit = {
                val stageHeight =
                    when {
                        compactHeight != null -> compactHeight
                        sideBySide || playable == null -> limit
                        reading ->
                            minOf(
                                limit,
                                width * 0.48f,
                                (maxStage - 112.dp).coerceAtLeast(MINIMUM_STACKED_STAGE_HEIGHT),
                            )
                        else ->
                            minOf(
                                limit,
                                (maxStage - 160.dp).coerceAtLeast(MINIMUM_STACKED_STAGE_HEIGHT),
                            )
                    }
                PlayerStage(
                    model,
                    playable,
                    detail,
                    Modifier.fillMaxWidth(),
                    stageHeight,
                    isPresented = showsVideo,
                )
                if (showsVideo && playable != null) {
                    PlaybackChrome(playable, chapters, model.captions != null)
                }
                if (showsVideo && playable != null && showsTimeline && !reading) {
                    MarkerLayer(
                        comments = detail.comments,
                        duration = playable.duration ?: 0.0,
                        onSelect = { marker ->
                            playable.seek(marker.time)
                            model.markerSelected(marker)
                        },
                        modifier = Modifier.padding(horizontal = CapTheme.compactMargin),
                    )
                }
            }
            val feed: @Composable (Modifier) -> Unit = { modifier ->
                Column(
                    modifier
                        .clip(RoundedCornerShape(topStart = 20.dp, topEnd = 20.dp))
                        .background(CapTheme.colors.canvas)
                ) {
                    val loadedTranscript = model.transcript as? CapDetailModel.Transcript.Loaded
                    if (aside) {
                        ReplyContext(
                            model,
                            playable,
                            detail,
                            Modifier.fillMaxWidth().weight(1f),
                        )
                    } else if (!hideToolbar)
                        PullToRefreshBox(
                            isRefreshing = !scrollPage && isRefreshing,
                            onRefresh = refresh,
                            enabled = !scrollPage,
                            modifier = Modifier.fillMaxWidth().weight(1f),
                        ) {
                            LazyColumn(
                                modifier = Modifier.fillMaxSize(),
                                state = list,
                                contentPadding =
                                    PaddingValues(
                                        top = if (reading) 0.dp else 14.dp,
                                        bottom = 24.dp,
                                    ),
                                verticalArrangement = Arrangement.spacedBy(6.dp),
                            ) {
                                if (!reading)
                                    item(key = HEADER_KEY) {
                                        Box(Modifier.padding(horizontal = CapTheme.compactMargin)) {
                                            Row(verticalAlignment = Alignment.CenterVertically) {
                                                Box(Modifier.weight(1f)) {
                                                    CapHeader(detail, owned)
                                                }
                                                if (
                                                    current == Section.Comments &&
                                                        model.threads.isNotEmpty()
                                                ) {
                                                    CommentSort(model)
                                                }
                                            }
                                        }
                                    }
                                if (inlineReactions && (!reading || !model.commentsEnabled)) {
                                    item(key = REACTIONS_KEY) {
                                        ReactionBar(
                                            model,
                                            playable,
                                            Modifier.padding(horizontal = CapTheme.spacing),
                                        )
                                    }
                                }
                                val sections = model.sections
                                if (
                                    current != null &&
                                        (sections.size > 1 || current == Section.Transcript)
                                ) {
                                    stickyHeader(key = SECTIONS_KEY) {
                                        Column(
                                            Modifier.fillMaxWidth()
                                                .background(CapTheme.colors.canvas)
                                        ) {
                                            if (hasTabs) {
                                                Row(
                                                    verticalAlignment = Alignment.CenterVertically
                                                ) {
                                                    Box(Modifier.weight(1f)) {
                                                        SectionPicker(model, sections, current)
                                                    }
                                                    if (
                                                        reactionMenu && current == Section.Comments
                                                    ) {
                                                        ReactionMenu(model, playable, width / 3)
                                                    }
                                                }
                                            }
                                            if (
                                                current == Section.Transcript &&
                                                    loadedTranscript != null
                                            ) {
                                                TranscriptSearch(
                                                    model,
                                                    loadedTranscript.cues,
                                                    session.toasts,
                                                    transcriptField,
                                                    Modifier.padding(horizontal = CapTheme.spacing),
                                                )
                                            }
                                        }
                                    }
                                }
                                when (current) {
                                    Section.Comments ->
                                        commentsSection(
                                            model,
                                            playable,
                                            revealedCommentId,
                                            session.toasts,
                                            showCounts,
                                        )
                                    Section.Summary -> summarySection(model, playable)
                                    Section.Transcript ->
                                        transcriptSection(
                                            model,
                                            playable,
                                            transcriptQuery,
                                        ) {
                                            transcriptField.setTextAndPlaceCursorAtEnd(it)
                                        }
                                    null -> {}
                                }
                            }
                        }
                    if (current == Section.Comments && model.commentsEnabled) {
                        CommentComposer(
                            model,
                            playable,
                            onFocusChange = onComposerFocusChange,
                            compactReply = aside,
                            editorOnly = hideToolbar,
                        )
                    }
                }
            }
            if (layout == CapPageLayout.SideBySide) {
                Row(Modifier.fillMaxSize().background(CapTheme.colors.viewer)) {
                    Column(
                        Modifier.weight(1f).fillMaxHeight().verticalScroll(rememberScrollState()),
                        content = stage,
                    )
                    feed(Modifier.weight(1f).fillMaxHeight())
                }
            } else {
                val page =
                    if (scrollPage) Modifier.verticalScroll(rememberScrollState()) else Modifier
                val controls =
                    if (scrollPage) Modifier
                    else
                        Modifier.heightIn(max = if (showsVideo) maxStage else 0.dp)
                            .then(if (showsVideo) Modifier else Modifier.clearAndSetSemantics {})
                            .verticalScroll(rememberScrollState(), enabled = showsVideo)
                PullToRefreshBox(
                    isRefreshing = scrollPage && isRefreshing,
                    onRefresh = refresh,
                    enabled = scrollPage,
                ) {
                    Column(Modifier.fillMaxSize().background(CapTheme.colors.viewer).then(page)) {
                        if (showsVideo || retainOutput) {
                            Column(Modifier.fillMaxWidth().then(controls), content = stage)
                        }
                        val details =
                            if (scrollPage) Modifier.height(height.coerceAtLeast(COMMENTS_ROOM))
                            else Modifier.weight(1f)
                        feed(Modifier.fillMaxWidth().then(details))
                    }
                }
            }
        }
    }
}

@Composable
private fun ReplyContext(
    model: CapDetailModel,
    player: CapPlayer?,
    detail: CapDetail,
    modifier: Modifier,
) {
    val reply = model.replyingTo ?: return
    val author =
        reply.author.name?.takeIf { it.isNotBlank() } ?: stringResource(R.string.comment_anonymous)
    val parentTime =
        model.threads
            .firstOrNull { thread ->
                thread.id == reply.id || thread.replies.any { it.id == reply.id }
            }
            ?.root
            ?.timestamp
    Row(
        modifier.background(CapTheme.colors.viewer).padding(horizontal = 12.dp),
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        if (player != null || model.isScreenshot) {
            PlayerStage(model, player, detail, Modifier.weight(1f).fillMaxHeight())
        }
        Column(Modifier.weight(1.8f).verticalScroll(rememberScrollState()).padding(bottom = 8.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text(
                    stringResource(R.string.composer_replying_to, author),
                    style = CapType.control,
                    color = Color.White,
                    modifier = Modifier.weight(1f),
                )
                CapIconButton(
                    R.drawable.ic_cancel,
                    stringResource(R.string.composer_cancel_reply),
                    onClick = model::cancelReply,
                    tint = Color.White,
                )
            }
            if (player != null) {
                Row(
                    Modifier.horizontalScroll(rememberScrollState()),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    CapIconButton(
                        if (player.isPlaying) R.drawable.ic_cap_pause else R.drawable.ic_cap_play,
                        stringResource(
                            if (player.isPlaying) R.string.player_pause else R.string.player_play
                        ),
                        onClick = player::togglePlay,
                        tint = Color.White,
                    )
                    Text(
                        CapFormat.timestamp(player.currentTime),
                        color = Color.White,
                        style = CapType.control.monospacedDigit(),
                    )
                    if (parentTime != null) {
                        val label =
                            stringResource(R.string.comment_play_from, spokenTime(parentTime))
                        TextButton(
                            modifier = Modifier.semantics { contentDescription = label },
                            onClick = { player.seek(parentTime) },
                        ) {
                            Text(
                                CapFormat.timestamp(parentTime),
                                color = CapTheme.colors.viewerFocus,
                                style = CapType.timeLink,
                                modifier = Modifier.clearAndSetSemantics {},
                            )
                        }
                    }
                }
            }
            Text(reply.content, color = Color.White, style = CapType.bodyText)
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

private val DETAIL_BAR_HEIGHT = 64.dp

@Composable
private fun safeWindowHeight(): Dp {
    val window = LocalWindowInfo.current.containerSize
    val safe = WindowInsets.safeDrawing
    return with(LocalDensity.current) {
        (window.height - safe.getTop(this) - safe.getBottom(this)).toDp()
    }
}

internal fun needsComposerSpace(safeHeight: Dp): Boolean =
    safeHeight < DETAIL_BAR_HEIGHT + COMMENT_FIELD_HEIGHT + COMMENT_PADDING * 2

internal enum class CapPageLayout {
    Stacked,
    VideoAside,
    SideBySide,
}

internal fun capStageLimit(
    width: Dp,
    height: Dp,
    fontScale: Float,
    comments: Boolean,
    widePane: Boolean,
): Dp {
    if (widePane && comments) {
        val discussion = 280.dp + 56.dp * (fontScale - 1f).coerceIn(0f, 1f)
        return (height - discussion).coerceAtLeast(height * 0.45f)
    }
    val readingRoom = if (comments) COMMENTS_ROOM else 180.dp
    val stageShare =
        when {
            width >= 600.dp -> 0.60f
            fontScale >= 1.5f -> 0.52f
            else -> 0.38f
        }
    return (height - readingRoom * fontScale).coerceAtLeast(height * stageShare)
}

internal fun capPageLayout(
    width: Dp,
    fullHeight: Dp,
    height: Dp,
    keyboardOpen: Boolean,
    inLibraryPane: Boolean = false,
): CapPageLayout {
    if (!inLibraryPane && width >= 640.dp && fullHeight < 480.dp) return CapPageLayout.SideBySide
    if (!keyboardOpen) return CapPageLayout.Stacked
    val video = (width * STAGE_HEIGHT_RATIO).coerceAtMost(360.dp)
    val room = if (width < SMALL_PHONE_WIDTH) 260.dp else 220.dp
    return if (height >= video + room) CapPageLayout.Stacked else CapPageLayout.VideoAside
}

private val HIGHLIGHT_DURATION = 3.seconds
private val SMALL_PHONE_WIDTH = 390.dp

@Composable
private fun ReactionMenu(model: CapDetailModel, player: CapPlayer?, maxWidth: Dp) {
    var open by remember { mutableStateOf(false) }
    val total = model.reactionCounts.sumOf { it.count }
    Box(Modifier.widthIn(max = maxWidth).padding(end = CapTheme.spacing)) {
        TextButton(onClick = { open = true }) {
            Text(
                pluralStringResource(R.plurals.marker_reactions, total, total),
                modifier = Modifier.weight(1f, fill = false),
                color = CapTheme.colors.link,
                style = CapType.control,
            )
            Icon(painterResource(R.drawable.ic_cap_chevron_down), null, tint = CapTheme.colors.link)
        }
        DropdownMenu(
            expanded = open,
            onDismissRequest = { open = false },
            modifier = Modifier.width(350.dp),
        ) {
            ReactionBar(model, player, Modifier.padding(horizontal = CapTheme.spacing))
            if (total > 0) {
                ReactionCounts(model, player, Modifier.padding(horizontal = CapTheme.spacing))
            }
        }
    }
}

@Composable
private fun SectionPicker(model: CapDetailModel, sections: List<Section>, current: Section) {
    val colors = CapTheme.colors
    val ordered = sections.sortedBy { it == Section.Summary }
    val count = model.threadedCommentCount
    val labels = ordered.map { section ->
        if (section == Section.Comments && count > 0) {
            stringResource(R.string.cap_section_comments_count, CapFormat.count(count))
        } else stringResource(section.title)
    }
    val index = ordered.indexOf(current)
    val measure = rememberTextMeasurer()
    BoxWithConstraints(
        Modifier.fillMaxWidth()
            .background(colors.canvas)
            .padding(horizontal = CapTheme.compactMargin)
    ) {
        val needed =
            with(LocalDensity.current) {
                labels.sumOf { label ->
                    maxOf(
                        CapTheme.touchTarget.roundToPx(),
                        measure.measure(label, style = CapType.control).size.width,
                        measure.measure(label, style = CapType.bodyText).size.width,
                    )
                } + (labels.size - 1) * 22.dp.roundToPx()
            }
        if (needed <= constraints.maxWidth) {
            CapScopeSegmentedControl(labels, index, onSelected = { model.section = ordered[it] })
        } else {
            var open by remember { mutableStateOf(false) }
            TextButton(
                onClick = { open = true },
                modifier = Modifier.heightIn(min = CapTheme.touchTarget),
            ) {
                Text(
                    labels[index],
                    modifier = Modifier.weight(1f, fill = false),
                    color = colors.link,
                    style = CapType.control,
                )
                Icon(painterResource(R.drawable.ic_cap_chevron_down), null, tint = colors.link)
            }
            DropdownMenu(expanded = open, onDismissRequest = { open = false }) {
                labels.forEachIndexed { i, label ->
                    DropdownMenuItem(
                        text = { Text(label, style = CapType.control) },
                        modifier = Modifier.semantics { selected = i == index },
                        onClick = {
                            open = false
                            model.section = ordered[i]
                        },
                        trailingIcon =
                            if (i == index) {
                                { Icon(painterResource(R.drawable.ic_cap_check), null) }
                            } else null,
                    )
                }
            }
            CapHairline(Modifier.align(Alignment.BottomCenter))
        }
    }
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
    isPresented: Boolean = true,
) {
    BoxWithConstraints(modifier.fillMaxWidth().background(CapTheme.colors.viewer)) {
        val stageHeight =
            if (constraints.hasFixedHeight) maxHeight
            else (maxWidth * 0.76f).coerceAtMost(heightLimit)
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
                        isPresented = isPresented,
                    ) {
                        BurstLayer(model, player.videoAspect)
                    }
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
            BurstLayer(model, STAGE_ASPECT)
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

internal fun scrollingStageHeight(stageHeight: Dp, viewportHeight: Dp): Dp? {
    val minimumViewport = MINIMUM_STACKED_STAGE_HEIGHT + PLAYBACK_PADDING + CapTheme.touchTarget
    if (stageHeight >= MINIMUM_STACKED_STAGE_HEIGHT && viewportHeight >= minimumViewport)
        return null
    return MINIMUM_STACKED_STAGE_HEIGHT
}

private val COMMENTS_ROOM = 228.dp
private val MINIMUM_STACKED_STAGE_HEIGHT = 96.dp
private val PLAYBACK_PADDING = 8.dp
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
