package so.cap.mobile.features.cap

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
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.foundation.text.input.setTextAndPlaceCursorAtEnd
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import kotlin.time.Duration.Companion.seconds
import kotlinx.coroutines.delay
import so.cap.kit.CapDetail
import so.cap.kit.CapFormat
import so.cap.mobile.R
import so.cap.mobile.app.SessionModel
import so.cap.mobile.designsystem.CapHairline
import so.cap.mobile.designsystem.CapScopeSegmentedControl
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.features.cap.CapDetailModel.Section

@Stable
internal class ConversationState(
    val comments: LazyListState,
    val transcript: LazyListState,
    val summary: LazyListState,
    val transcriptField: TextFieldState,
) {
    fun list(section: Section?): LazyListState =
        when (section) {
            Section.Transcript -> transcript
            Section.Summary -> summary
            else -> comments
        }
}

@Composable
internal fun rememberConversationState(model: CapDetailModel): ConversationState {
    val comments = rememberLazyListState()
    val transcript = rememberLazyListState()
    val summary = rememberLazyListState()
    val field =
        rememberSaveable(model.currentSection, saver = TextFieldState.Saver) { TextFieldState() }
    return remember(comments, transcript, summary, field) {
        ConversationState(comments, transcript, summary, field)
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
    reactionsInMenu: Boolean = false,
) {
    val owned = detail.cap.isOwned(session.credentials.userId)
    val current = model.currentSection
    val reading = current == Section.Transcript || current == Section.Summary
    val transcriptQuery = state.transcriptField.text.toString()
    val hasTabs = model.sections.size > 1
    val inlineReactions = model.reactionsEnabled && !reactionsInMenu
    val showCounts = inlineReactions && model.reactionCounts.isNotEmpty()
    val loadedTranscript = model.transcript as? CapDetailModel.Transcript.Loaded
    LaunchedEffect(current) { if (current == Section.Transcript) model.loadTranscript() }
    LaunchedEffect(model.sectionRevealRequests, transcriptQuery) {
        if (model.sectionRevealRequests != 0 && current == Section.Transcript) {
            state.transcript.scrollToItem(0)
        }
    }
    val highlighted = model.highlightedCommentId
    val missingComment = stringResource(R.string.viewer_comment_unavailable)
    var revealedCommentId by remember { mutableStateOf<String?>(null) }
    LaunchedEffect(highlighted, reactionsInMenu) {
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
        state.comments.animateScrollToItem(
            firstThread + offset,
            -state.comments.layoutInfo.viewportSize.height / 3,
        )
        revealedCommentId = id
        delay(HIGHLIGHT_DURATION)
        model.highlightedCommentId = null
    }
    LazyColumn(
        modifier = modifier.fillMaxSize(),
        state = state.list(current),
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
                        if (current == Section.Comments && model.threads.isNotEmpty()) {
                            CommentSort(model)
                        }
                    }
                }
            }
        if (inlineReactions && (!reading || !model.commentsEnabled)) {
            item(key = REACTIONS_KEY) {
                ReactionBar(
                    model,
                    player,
                    Modifier.padding(horizontal = CapTheme.spacing),
                )
            }
        }
        val sections = model.sections
        if (current != null && (sections.size > 1 || current == Section.Transcript)) {
            stickyHeader(key = SECTIONS_KEY) {
                Column(Modifier.fillMaxWidth().background(CapTheme.colors.canvas)) {
                    if (hasTabs) {
                        Row(verticalAlignment = Alignment.CenterVertically) {
                            Box(Modifier.weight(1f)) {
                                SectionPicker(model, sections, current)
                            }
                            if (reactionsInMenu && current == Section.Comments) {
                                ReactionMenu(model, player, MENU_WIDTH)
                            }
                        }
                    }
                    if (current == Section.Transcript && loadedTranscript != null) {
                        TranscriptSearch(
                            model,
                            loadedTranscript.cues,
                            session.toasts,
                            state.transcriptField,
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
                    player,
                    revealedCommentId,
                    session.toasts,
                    showCounts,
                )
            Section.Summary -> summarySection(model, player)
            Section.Transcript ->
                transcriptSection(
                    model,
                    player,
                    transcriptQuery,
                ) {
                    state.transcriptField.setTextAndPlaceCursorAtEnd(it)
                }
            null -> {}
        }
    }
}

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
private const val SECTIONS_KEY = "sections"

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

private val HIGHLIGHT_DURATION = 3.seconds
private val MENU_WIDTH = 220.dp
