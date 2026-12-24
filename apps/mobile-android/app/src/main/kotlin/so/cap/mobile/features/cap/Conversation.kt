package so.cap.mobile.features.cap

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.ExitTransition
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.fadeIn
import androidx.compose.animation.scaleIn
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.dp
import kotlin.time.Duration.Companion.seconds
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.withTimeoutOrNull
import so.cap.kit.CapDetail
import so.cap.kit.CapFormat
import so.cap.mobile.R
import so.cap.mobile.app.SessionModel
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapTabs
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.features.cap.CapDetailModel.Section

@Stable
internal class ConversationState(
    val comments: LazyListState,
    val summary: LazyListState,
    val reading: TranscriptReading,
) {
    fun list(section: Section?): LazyListState =
        when (section) {
            Section.Transcript -> reading.list
            Section.Summary -> summary
            else -> comments
        }

    fun carry(from: Section?, to: Section) {
        val before = list(from)
        val after = list(to)
        val tabs = before.layoutInfo.visibleItemsInfo.firstOrNull { it.key == SECTIONS_KEY }
        val stuck = tabs == null || tabs.offset <= 0
        if (!stuck) {
            after.requestScrollToItem(
                before.firstVisibleItemIndex,
                before.firstVisibleItemScrollOffset,
            )
        } else if (after.firstVisibleItemIndex == 0) {
            after.requestScrollToItem(tabs?.index ?: 1)
        }
    }
}

@Composable
internal fun rememberConversationState(model: CapDetailModel): ConversationState {
    val comments = rememberLazyListState()
    val transcript = rememberLazyListState()
    val summary = rememberLazyListState()
    val field =
        rememberSaveable(model.id.rawValue, saver = TextFieldState.Saver) { TextFieldState() }
    return remember(comments, transcript, summary, field) {
        ConversationState(comments, summary, TranscriptReading(transcript, field))
    }
}

@Composable
internal fun ConversationEffects(model: CapDetailModel, player: CapPlayer?, detail: CapDetail) {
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
}

@OptIn(ExperimentalFoundationApi::class)
@Composable
internal fun ConversationFeed(
    model: CapDetailModel,
    player: CapPlayer?,
    detail: CapDetail,
    session: SessionModel,
    state: ConversationState,
    modifier: Modifier = Modifier,
) {
    val current = model.currentSection
    val sections = model.sections
    val reading = state.reading
    val list = state.list(current)
    val text = (model.transcript as? CapDetailModel.Transcript.Loaded)?.text
    val contents = rememberSummaryContents(model)
    val matches =
        remember(text, reading.query) {
            reading.query.takeIf { it.isNotEmpty() }?.let { text?.search(it) }
        }
    val clock = remember(player) { { player?.let { it.scrubTime ?: it.currentTime } } }
    val activeComment =
        remember(model, player) { derivedStateOf { clock()?.let(model::momentAt)?.id } }
    val passedComment =
        remember(model, player) {
            derivedStateOf {
                val now = clock() ?: return@derivedStateOf null
                model.moments.lastOrNull { (it.timestamp ?: 0.0) <= now }?.id
            }
        }
    val activeSentence =
        remember(text, player) { derivedStateOf { clock()?.let { text?.sentenceAt(it) } } }
    val activeChapter =
        remember(contents, player) {
            derivedStateOf { clock()?.let { activeChapter(contents.chapters, it) } }
        }
    val density = LocalDensity.current
    val hand =
        rememberMarginHand(
            list,
            place = { spot, rowSize ->
                when (current) {
                    Section.Transcript ->
                        activeSentence.value?.let {
                            text?.let { all -> reading.lineCenter(all, it) }
                        }
                    Section.Summary -> rowSize / 2f
                    else -> with(density) { (ROOT_TOP + ROOT_AVATAR / 2).toPx() }
                }
            },
            spot = {
                when (current) {
                    Section.Transcript ->
                        activeSentence.value
                            ?.takeIf { reading.query.isEmpty() }
                            ?.let {
                                HandSpot(TranscriptReading.paragraphKey(it.paragraph), it.index)
                            }
                    Section.Summary -> activeChapter.value?.let { HandSpot(chapterKey(it)) }
                    else ->
                        passedComment.value
                            ?.takeIf { model.commentOrder == CapDetailModel.CommentOrder.Video }
                            ?.let { HandSpot(model.rowKey(it)) }
                }
            },
        )
    val lead = if (current == null) 1 else 2
    LaunchedEffect(current) { if (current == Section.Transcript) model.loadTranscript() }
    LaunchedEffect(model.sectionRevealRequests, reading.query) {
        if (
            model.sectionRevealRequests != 0 &&
                current == Section.Transcript &&
                reading.query.isNotEmpty()
        ) {
            reading.list.scrollToItem(lead - 1)
        }
    }
    FollowTheVideo(reading, text, player, shown = current == Section.Transcript)
    RevealComment(model, session, state.comments, lead)
    val appear = remember { Animatable(1f) }
    var before by remember { mutableStateOf(current) }
    LaunchedEffect(current) {
        if (before != current) {
            before = current
            appear.snapTo(0f)
            appear.animateTo(1f, CapMotion.smooth())
        }
    }
    val entrance = Modifier.graphicsLayer {
        alpha = appear.value
        translationY = (1f - appear.value) * 10.dp.toPx()
    }
    Box(modifier.fillMaxSize()) {
        LazyColumn(
            modifier = Modifier.fillMaxSize().marginHand(hand, list, SECTIONS_KEY),
            state = list,
            contentPadding = PaddingValues(top = FEED_TOP, bottom = 24.dp),
        ) {
            item(key = HEADER_KEY, contentType = HEADER_KEY) {
                CapHeader(model, player, detail, Modifier.padding(horizontal = MARGIN))
            }
            val searches = current == Section.Transcript && text != null
            if (current != null) {
                stickyHeader(key = SECTIONS_KEY, contentType = SECTIONS_KEY) {
                    Column(Modifier.fillMaxWidth().background(CapTheme.colors.canvas)) {
                        SectionPicker(
                            model,
                            sections,
                            current,
                            onSelect = {
                                state.carry(current, it)
                                model.section = it
                            },
                        ) {
                            if (searches) {
                                TranscriptOptions(detail.cap.title, text, session.toasts)
                            } else if (current == Section.Comments && showsCommentOrder(model)) {
                                CommentOrder(model)
                            }
                        }
                        if (searches) TranscriptSearch(model, reading)
                    }
                }
            }
            reading.lead = lead
            when (current) {
                Section.Comments -> commentsSection(model, player, session, activeComment, entrance)
                Section.Summary -> summarySection(model, player, contents, activeChapter, entrance)
                Section.Transcript ->
                    transcriptSection(model, player, reading, matches, activeSentence, entrance)
                null -> {}
            }
        }
        if (current == Section.Transcript && text != null) {
            ReadingControls(
                reading,
                text,
                activeSentence,
                session.toasts,
                Modifier.align(Alignment.BottomCenter),
            )
        }
    }
}

@Composable
private fun RevealComment(
    model: CapDetailModel,
    session: SessionModel,
    list: LazyListState,
    lead: Int,
) {
    val highlighted = model.highlightedCommentId
    val missing = stringResource(R.string.viewer_comment_unavailable)
    val ahead by rememberUpdatedState(lead)
    LaunchedEffect(highlighted?.let(model::rowKey)) {
        val id = highlighted ?: return@LaunchedEffect
        val row = if (model.commentsEnabled) model.revealRow(id) else null
        if (row == null) {
            model.highlightedCommentId = null
            if (id == model.target.commentId) session.toasts.show(missing, CapIcons.Comment)
            return@LaunchedEffect
        }
        model.section = Section.Comments
        withTimeoutOrNull(HIGHLIGHT_DURATION) {
            snapshotFlow { list.layoutInfo.viewportSize.height }
                .collectLatest { list.animateScrollToItem(ahead + row, -it / 3) }
        }
        model.highlightedCommentId = null
    }
}

@Composable
private fun SectionPicker(
    model: CapDetailModel,
    sections: List<Section>,
    current: Section,
    onSelect: (Section) -> Unit,
    trailing: @Composable () -> Unit,
) {
    val ordered = sections.sortedBy { it == Section.Summary }
    val count = model.threadedCommentCount
    val counts = count > 0 && LocalDensity.current.fontScale < LARGE_TEXT
    CapTabs(
        ordered.map { section ->
            if (section == Section.Comments && counts) {
                stringResource(R.string.cap_section_comments_count, CapFormat.count(count))
            } else stringResource(section.title)
        },
        ordered.indexOf(current),
        onSelect = { onSelect(ordered[it]) },
        modifier = Modifier.padding(start = MARGIN, end = 8.dp),
        trailing = trailing,
    )
}

@Composable
internal fun CapTitle(title: String) {
    var open by rememberSaveable(title) { mutableStateOf(false) }
    var isCut by remember(title) { mutableStateOf(false) }
    val expand = stringResource(R.string.cap_title_expand)
    Text(
        title,
        modifier =
            Modifier.then(
                    if (isCut)
                        Modifier.clickable(
                            interactionSource = null,
                            indication = null,
                            onClickLabel = expand,
                        ) {
                            open = true
                        }
                    else Modifier
                )
                .semantics { heading() },
        color = CapTheme.colors.onCanvas,
        style = CapType.panelHeading,
        maxLines = if (open) Int.MAX_VALUE else TITLE_LINES,
        overflow = TextOverflow.Ellipsis,
        onTextLayout = { isCut = it.hasVisualOverflow },
    )
}

/** Android scales large text less than small, and a line keeps its proportion to the letters. */
internal fun Density.lineOf(style: TextStyle): Float =
    style.fontSize.toPx() * style.lineHeight.value / style.fontSize.value

/**
 * How much of the page the conversation needs under an open video: the title, the details, whole
 * tabs, the first line of the first comment and the closed comment box. Known before the Cap has
 * loaded, and the same whatever is said or selected, so the video never changes size for it.
 */
@Composable
internal fun rememberConversationRoom(title: String?): Density.(width: Int) -> Float {
    val measurer = rememberTextMeasurer(cacheSize = 2)
    return remember(measurer, title) {
        { width ->
            val lines =
                if (title.isNullOrEmpty()) lineOf(CapType.panelHeading)
                else
                    measurer
                        .measure(
                            title,
                            CapType.panelHeading,
                            overflow = TextOverflow.Ellipsis,
                            maxLines = TITLE_LINES,
                            constraints =
                                Constraints(
                                    maxWidth = (width - 2 * MARGIN.roundToPx()).coerceAtLeast(0)
                                ),
                        )
                        .size
                        .height
                        .toFloat()
            FEED_TOP.toPx() +
                lines +
                lineOf(CapType.secondary) +
                (HEADER_GAP * 2 + CapTheme.touchTarget).toPx() +
                firstComment() +
                composerHeight()
        }
    }
}

@Composable
private fun CapHeader(
    model: CapDetailModel,
    player: CapPlayer?,
    detail: CapDetail,
    modifier: Modifier,
) {
    val cap = detail.cap
    val owned = model.isOwner
    val colors = CapTheme.colors
    val owner =
        if (owned) stringResource(R.string.viewer_you)
        else
            cap.ownerName.takeIf { it.isNotBlank() }
                ?: stringResource(
                    if (detail.viewer.isScreenshot) R.string.cap_kind_screenshot
                    else R.string.cap_kind_instant
                )
    val views =
        pluralStringResource(
            R.plurals.cap_view_count,
            cap.viewCount,
            CapFormat.count(cap.viewCount),
        )
    Column(
        modifier.padding(bottom = HEADER_GAP),
        verticalArrangement = Arrangement.spacedBy(HEADER_GAP),
    ) {
        SelectionContainer { CapTitle(cap.title.ifEmpty { stringResource(R.string.cap_untitled) }) }
        Row(
            horizontalArrangement = Arrangement.spacedBy(6.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            if (owned) {
                Icon(
                    painterResource(if (cap.isPublic) CapIcons.Globe else CapIcons.Lock),
                    stringResource(if (cap.isPublic) R.string.cap_public else R.string.cap_private),
                    tint = colors.onCanvasSecondary,
                    modifier = Modifier.size(15.dp),
                )
            }
            val seen = "${CapFormat.relative(cap.createdAt)} · $views"
            if (LocalDensity.current.fontScale < LARGE_TEXT) {
                Row(Modifier.weight(1f).semantics(mergeDescendants = true) {}) {
                    Text(
                        owner,
                        modifier = Modifier.weight(1f, fill = false),
                        color = colors.onCanvasSecondary,
                        style = CapType.secondary,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                    Text(
                        " · $seen",
                        color = colors.onCanvasSecondary,
                        style = CapType.secondary,
                        maxLines = 1,
                    )
                }
            } else {
                Text(
                    "$owner · $seen",
                    modifier = Modifier.weight(1f),
                    color = colors.onCanvasSecondary,
                    style = CapType.secondary,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                )
            }
            AnimatedVisibility(
                visible = model.reactionsEnabled && model.reactions.isNotEmpty(),
                enter = scaleIn(CapMotion.bouncy(), 0.6f) + fadeIn(CapMotion.snappy()),
                exit = ExitTransition.None,
            ) {
                ReactionSummary(model, player)
            }
        }
        val upload = cap.upload
        if (upload != null && cap.isProcessing) {
            Text(upload.statusText, color = colors.onCanvasSecondary, style = CapType.secondary)
        }
    }
}

private const val HEADER_KEY = "header"
internal const val SECTIONS_KEY = "sections"
internal val FEED_TOP = 16.dp
private val HEADER_GAP = 4.dp
private const val TITLE_LINES = 2
private val HIGHLIGHT_DURATION = 3.seconds
