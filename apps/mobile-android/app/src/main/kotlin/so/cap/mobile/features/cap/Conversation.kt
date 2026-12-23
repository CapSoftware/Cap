package so.cap.mobile.features.cap

import androidx.compose.animation.core.Animatable
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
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
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.unit.dp
import kotlin.time.Duration.Companion.seconds
import kotlinx.coroutines.delay
import so.cap.kit.CapDetail
import so.cap.kit.CapFormat
import so.cap.mobile.R
import so.cap.mobile.app.SessionModel
import so.cap.mobile.designsystem.CapHairline
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapScopeSegmentedControl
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
    val hasTabs = sections.size > 1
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
    LaunchedEffect(current) { if (current == Section.Transcript) model.loadTranscript() }
    LaunchedEffect(model.sectionRevealRequests, reading.query) {
        if (
            model.sectionRevealRequests != 0 &&
                current == Section.Transcript &&
                reading.query.isNotEmpty()
        ) {
            reading.list.scrollToItem(if (hasTabs) 1 else 0)
        }
    }
    FollowTheVideo(reading, text, player, shown = current == Section.Transcript)
    val showsReactions = model.reactions.isNotEmpty() && model.reactionsEnabled
    val lead = 1 + listOf(showsReactions, hasTabs, showsCommentOrder(model)).count { it }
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
            contentPadding = PaddingValues(top = 16.dp, bottom = 24.dp),
        ) {
            item(key = HEADER_KEY, contentType = HEADER_KEY) {
                CapHeader(detail, model.isOwner, Modifier.padding(horizontal = MARGIN))
            }
            if (showsReactions) {
                item(key = REACTIONS_KEY, contentType = REACTIONS_KEY) {
                    ReactionSummary(
                        model,
                        player,
                        Modifier.padding(start = MARGIN - 4.dp, end = 12.dp),
                    )
                }
            }
            val searches = current == Section.Transcript && text != null
            if (hasTabs || searches) {
                stickyHeader(key = SECTIONS_KEY, contentType = SECTIONS_KEY) {
                    Column(Modifier.fillMaxWidth().background(CapTheme.colors.canvas)) {
                        if (hasTabs && current != null) {
                            SectionPicker(model, sections, current) {
                                state.carry(current, it)
                                model.section = it
                            }
                        }
                        if (searches) {
                            TranscriptSearch(model, text, session.toasts, reading, Modifier)
                        }
                    }
                }
            }
            reading.lead = 1 + listOf(showsReactions, hasTabs || searches).count { it }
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
            if (id == model.target.commentId) session.toasts.show(missing, R.drawable.ic_forum)
            return@LaunchedEffect
        }
        model.section = Section.Comments
        list.animateScrollToItem(ahead + row, -list.layoutInfo.viewportSize.height / 3)
        delay(HIGHLIGHT_DURATION)
        model.highlightedCommentId = null
    }
}

@Composable
private fun SectionPicker(
    model: CapDetailModel,
    sections: List<Section>,
    current: Section,
    onSelect: (Section) -> Unit,
) {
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
            CapScopeSegmentedControl(labels, index, onSelected = { onSelect(ordered[it]) })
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
                            onSelect(ordered[i])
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

@Composable
private fun CapHeader(detail: CapDetail, owned: Boolean, modifier: Modifier) {
    val cap = detail.cap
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
    Column(modifier.padding(bottom = 4.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
        SelectionContainer {
            Text(
                cap.title.ifEmpty { stringResource(R.string.cap_untitled) },
                modifier = Modifier.semantics { heading() },
                color = colors.onCanvas,
                style = CapType.panelHeading,
            )
        }
        Row(
            horizontalArrangement = Arrangement.spacedBy(6.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            if (owned) {
                Icon(
                    painterResource(if (cap.isPublic) R.drawable.ic_public else R.drawable.ic_lock),
                    stringResource(if (cap.isPublic) R.string.cap_public else R.string.cap_private),
                    tint = colors.onCanvasSecondary,
                    modifier = Modifier.size(15.dp),
                )
            }
            Text(
                "$owner · ${CapFormat.relative(cap.createdAt)} · $views",
                color = colors.onCanvasSecondary,
                style = CapType.secondary,
            )
        }
        val upload = cap.upload
        if (upload != null && cap.isProcessing) {
            Text(upload.statusText, color = colors.onCanvasSecondary, style = CapType.secondary)
        }
    }
}

private const val HEADER_KEY = "header"
private const val REACTIONS_KEY = "reactions"
internal const val SECTIONS_KEY = "sections"
private val HIGHLIGHT_DURATION = 3.seconds
