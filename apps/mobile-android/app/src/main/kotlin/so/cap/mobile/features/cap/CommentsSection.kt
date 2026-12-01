package so.cap.mobile.features.cap

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.util.Patterns
import androidx.annotation.StringRes
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.tween
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.relocation.BringIntoViewRequester
import androidx.compose.foundation.relocation.bringIntoViewRequester
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.CustomAccessibilityAction
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.customActions
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.LinkAnnotation
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.TextLinkStyles
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import so.cap.kit.CapComment
import so.cap.kit.CapFormat
import so.cap.kit.CommentThread
import so.cap.mobile.R
import so.cap.mobile.designsystem.Avatar
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.EmptyState
import so.cap.mobile.designsystem.monospacedDigit

internal fun LazyListScope.commentsSection(
    model: CapDetailModel,
    player: CapPlayer?,
    revealedCommentId: String?,
) {
    if (model.showsReactionCounts) {
        item(key = REACTION_COUNTS_KEY) {
            ReactionCounts(model, player, Modifier.padding(horizontal = CapTheme.spacing))
        }
    }
    val threads = model.orderedThreads
    if (threads.isEmpty()) {
        item(key = COMMENTS_EMPTY_KEY) {
            EmptyState(
                icon = R.drawable.ic_forum,
                title = stringResource(R.string.comments_empty_title),
                modifier = Modifier.padding(vertical = 12.dp),
                description = stringResource(R.string.comments_empty_message),
            )
        }
        return
    }
    item(key = COMMENTS_HEADER_KEY) {
        CommentsHeader(model, Modifier.padding(horizontal = CapTheme.spacing))
    }
    items(threads, key = { it.id }) { thread ->
        ThreadView(
            thread,
            model,
            player,
            revealedCommentId,
            Modifier.padding(horizontal = CapTheme.spacing),
        )
    }
}

@Composable
private fun CommentsHeader(model: CapDetailModel, modifier: Modifier) {
    val total = model.threadedCommentCount
    var sorting by remember { mutableStateOf(false) }
    val order = stringResource(model.commentOrder.title)
    val sortLabel = stringResource(R.string.comments_sort_label, order)
    Row(modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
        Text(
            pluralStringResource(R.plurals.comments_count, total, CapFormat.count(total)),
            modifier = Modifier.weight(1f).semantics { heading() },
            style = CapType.headline,
        )
        Box {
            TextButton(
                onClick = { sorting = true },
                modifier = Modifier.semantics { contentDescription = sortLabel },
            ) {
                Icon(
                    painterResource(R.drawable.ic_swap_vert),
                    contentDescription = null,
                    modifier = Modifier.size(18.dp),
                )
                Spacer(Modifier.width(6.dp))
                Text(order, style = CapType.subheadline.copy(fontWeight = FontWeight.Medium))
            }
            DropdownMenu(expanded = sorting, onDismissRequest = { sorting = false }) {
                for (option in CapDetailModel.CommentOrder.entries) {
                    DropdownMenuItem(
                        text = { Text(stringResource(option.title)) },
                        onClick = {
                            model.commentOrder = option
                            sorting = false
                        },
                        trailingIcon =
                            if (option == model.commentOrder) {
                                { Icon(painterResource(R.drawable.ic_check), null) }
                            } else {
                                null
                            },
                    )
                }
            }
        }
    }
}

@Composable
private fun ThreadView(
    thread: CommentThread,
    model: CapDetailModel,
    player: CapPlayer?,
    revealedCommentId: String?,
    modifier: Modifier,
) {
    Column(modifier, verticalArrangement = Arrangement.spacedBy(6.dp)) {
        CommentRow(thread.root, model, player, isReply = false, revealedCommentId)
        if (thread.replies.isEmpty()) return@Column
        var expanded by rememberSaveable { mutableStateOf(false) }
        val highlightsAReply = thread.replies.any { it.id == model.highlightedCommentId }
        LaunchedEffect(highlightsAReply) { if (highlightsAReply) expanded = true }
        val showAll = expanded || thread.replies.size <= COLLAPSED_REPLIES + 1 || highlightsAReply
        val visible = if (showAll) thread.replies else thread.replies.take(COLLAPSED_REPLIES)
        val line = MaterialTheme.colorScheme.outlineVariant
        Column(
            Modifier.padding(start = 12.dp).drawBehind {
                val inset = 6.dp.toPx()
                if (size.height <= inset * 2) return@drawBehind
                drawRoundRect(
                    color = line,
                    topLeft = Offset(4.dp.toPx(), inset),
                    size = Size(2.dp.toPx(), size.height - inset * 2),
                    cornerRadius = CornerRadius(1.dp.toPx()),
                )
            },
            verticalArrangement = Arrangement.spacedBy(4.dp),
        ) {
            for (reply in visible) {
                CommentRow(reply, model, player, isReply = true, revealedCommentId)
            }
            if (!showAll) {
                val hidden = thread.replies.size - visible.size
                TextButton(
                    onClick = { expanded = true },
                    modifier = Modifier.padding(start = 10.dp),
                ) {
                    Icon(
                        painterResource(R.drawable.ic_expand_more),
                        contentDescription = null,
                        modifier = Modifier.size(16.dp),
                    )
                    Spacer(Modifier.width(4.dp))
                    Text(
                        pluralStringResource(R.plurals.comment_show_more, hidden, hidden),
                        style = CapType.footnote.copy(fontWeight = FontWeight.SemiBold),
                    )
                }
            }
        }
    }
}

@Composable
private fun CommentRow(
    comment: CapComment,
    model: CapDetailModel,
    player: CapPlayer?,
    isReply: Boolean,
    revealedCommentId: String?,
) {
    val context = LocalContext.current
    val reveal = remember { BringIntoViewRequester() }
    val isRevealed = revealedCommentId == comment.id
    LaunchedEffect(isRevealed) { if (isRevealed) reveal.bringIntoView() }
    val haptics = LocalHapticFeedback.current
    val secondary = MaterialTheme.colorScheme.onSurfaceVariant
    val accent = MaterialTheme.colorScheme.primary
    val authorName =
        comment.author.name?.trim()?.ifEmpty { null } ?: stringResource(R.string.comment_anonymous)
    val timestamp = comment.timestamp
    val nowPlaying by
        remember(comment.id, timestamp, player) {
            derivedStateOf {
                player != null &&
                    timestamp != null &&
                    player.currentTime >= timestamp &&
                    player.currentTime < timestamp + NOW_PLAYING_SECONDS
            }
        }
    val isPending = comment.id in model.pendingCommentIds
    val isHighlighted = model.highlightedCommentId == comment.id
    val tint by
        animateColorAsState(
            when {
                isHighlighted -> accent.copy(alpha = 0.14f)
                nowPlaying -> accent.copy(alpha = 0.07f)
                else -> Color.Transparent
            },
            tween(if (isHighlighted || nowPlaying) 250 else 400),
        )
    val canReply = model.commentsEnabled && !isPending
    val replyLabel = stringResource(R.string.comment_reply)
    val replyToLabel = stringResource(R.string.comment_reply_to, authorName)
    var menu by remember { mutableStateOf(false) }
    var confirmingDelete by remember { mutableStateOf(false) }
    val isMine = model.isMine(comment)
    val deleteLabel = stringResource(R.string.comment_delete)
    val copyLabel = stringResource(R.string.comment_copy)
    val playLabel = timestamp?.let {
        stringResource(R.string.comment_play_from, CapFormat.timestamp(it))
    }
    val copy = { copyPlainText(context, R.string.comment_clip_label, comment.content) }
    val play = { if (timestamp != null) player?.seek(timestamp) }
    Box(Modifier.bringIntoViewRequester(reveal).alpha(if (isPending) PENDING_ALPHA else 1f)) {
        Row(
            Modifier.fillMaxWidth()
                .clip(RoundedCornerShape(16.dp))
                .background(tint)
                .pointerInput(comment.id, isPending) {
                    if (isPending) return@pointerInput
                    detectTapGestures(
                        onLongPress = {
                            haptics.performHapticFeedback(HapticFeedbackType.LongPress)
                            menu = true
                        }
                    )
                }
                .semantics(mergeDescendants = true) {
                    if (isPending) return@semantics
                    customActions = buildList {
                        if (canReply) {
                            add(
                                CustomAccessibilityAction(replyLabel) {
                                    model.startReply(comment)
                                    true
                                }
                            )
                        }
                        add(CustomAccessibilityAction(copyLabel) { copy().let { true } })
                        if (playLabel != null) {
                            add(CustomAccessibilityAction(playLabel) { play().let { true } })
                        }
                        if (isMine) {
                            add(
                                CustomAccessibilityAction(deleteLabel) {
                                    confirmingDelete = true
                                    true
                                }
                            )
                        }
                    }
                }
                .padding(10.dp),
            horizontalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            Avatar(
                name = authorName,
                imageUrl = comment.author.imageUrl,
                size = if (isReply) 26.dp else 34.dp,
            )
            Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(5.dp)) {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Row(
                        Modifier.weight(1f),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                    ) {
                        Text(
                            authorName,
                            modifier = Modifier.weight(1f, fill = false),
                            style = CapType.subheadline.copy(fontWeight = FontWeight.SemiBold),
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                        Text(
                            if (isPending) stringResource(R.string.comment_sending)
                            else CapFormat.relative(comment.createdAt),
                            color = secondary,
                            style = CapType.caption,
                            maxLines = 1,
                        )
                    }
                    if (timestamp != null && !isReply) {
                        TimestampChip(timestamp, nowPlaying, onClick = play)
                    }
                }
                LinkifiedText(comment.content, style = CapType.body)
                if (canReply) {
                    Text(
                        replyLabel,
                        modifier =
                            Modifier.clickable(role = Role.Button) { model.startReply(comment) }
                                .clearAndSetSemantics {
                                    contentDescription = replyToLabel
                                    role = Role.Button
                                },
                        color = secondary,
                        style = CapType.footnote.copy(fontWeight = FontWeight.SemiBold),
                    )
                }
            }
        }
        DropdownMenu(expanded = menu, onDismissRequest = { menu = false }) {
            DropdownMenuItem(
                text = { Text(copyLabel) },
                leadingIcon = { Icon(painterResource(R.drawable.ic_content_copy), null) },
                onClick = {
                    menu = false
                    copy()
                },
            )
            if (model.commentsEnabled) {
                DropdownMenuItem(
                    text = { Text(replyLabel) },
                    leadingIcon = { Icon(painterResource(R.drawable.ic_reply), null) },
                    onClick = {
                        menu = false
                        model.startReply(comment)
                    },
                )
            }
            if (playLabel != null) {
                DropdownMenuItem(
                    text = { Text(playLabel) },
                    leadingIcon = { Icon(painterResource(R.drawable.ic_play_arrow), null) },
                    onClick = {
                        menu = false
                        play()
                    },
                )
            }
            if (isMine) {
                val destructive = MaterialTheme.colorScheme.error
                DropdownMenuItem(
                    text = { Text(deleteLabel, color = destructive) },
                    leadingIcon = {
                        Icon(painterResource(R.drawable.ic_delete), null, tint = destructive)
                    },
                    onClick = {
                        menu = false
                        confirmingDelete = true
                    },
                )
            }
        }
    }
    if (confirmingDelete) {
        AlertDialog(
            onDismissRequest = { confirmingDelete = false },
            title = { Text(stringResource(R.string.comment_delete_title)) },
            text =
                if (isReply) {
                    null
                } else {
                    { Text(stringResource(R.string.comment_delete_message)) }
                },
            confirmButton = {
                TextButton(
                    onClick = {
                        confirmingDelete = false
                        model.deleteComment(comment)
                    }
                ) {
                    Text(deleteLabel, color = MaterialTheme.colorScheme.error)
                }
            },
            dismissButton = {
                TextButton(onClick = { confirmingDelete = false }) {
                    Text(stringResource(R.string.action_cancel))
                }
            },
        )
    }
}

@Composable
private fun TimestampChip(time: Double, isActive: Boolean, onClick: () -> Unit) {
    val accent = MaterialTheme.colorScheme.primary
    val label = stringResource(R.string.comment_play_from, CapFormat.timestamp(time))
    val content = if (isActive) Color.White else accent
    Row(
        Modifier.clip(CircleShape)
            .background(if (isActive) accent else accent.copy(alpha = 0.12f))
            .clickable(role = Role.Button, onClick = onClick)
            .clearAndSetSemantics {
                contentDescription = label
                role = Role.Button
            }
            .padding(horizontal = 8.dp, vertical = 4.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(4.dp),
    ) {
        Icon(
            painterResource(if (isActive) R.drawable.ic_volume_up else R.drawable.ic_play_arrow),
            contentDescription = null,
            tint = content,
            modifier = Modifier.size(12.dp),
        )
        Text(
            CapFormat.timestamp(time),
            color = content,
            style = CapType.caption.copy(fontWeight = FontWeight.SemiBold).monospacedDigit(),
        )
    }
}

@Composable
internal fun LinkifiedText(text: String, style: TextStyle, modifier: Modifier = Modifier) {
    val accent = MaterialTheme.colorScheme.primary
    val linked =
        remember(text, accent) {
            linkified(
                text,
                TextLinkStyles(
                    SpanStyle(color = accent, textDecoration = TextDecoration.Underline)
                ),
            )
        }
    Text(linked, modifier = modifier, style = style)
}

private fun linkified(text: String, styles: TextLinkStyles): AnnotatedString =
    buildAnnotatedString {
        append(text)
        if (text.length >= MAX_LINKIFIED_LENGTH) return@buildAnnotatedString
        val matcher = Patterns.WEB_URL.matcher(text)
        var found = 0
        while (found < MAX_LINKS && matcher.find()) {
            found += 1
            val match = matcher.group()
            val scheme = match.substringBefore("://", "").lowercase()
            val url =
                when (scheme) {
                    "http",
                    "https" -> match
                    "" -> "http://$match"
                    else -> continue
                }
            addLink(LinkAnnotation.Url(url, styles), matcher.start(), matcher.end())
        }
    }

internal fun copyPlainText(context: Context, @StringRes label: Int, text: String) {
    context
        .getSystemService(ClipboardManager::class.java)
        .setPrimaryClip(ClipData.newPlainText(context.getString(label), text))
}

private const val REACTION_COUNTS_KEY = "reaction-counts"
private const val COMMENTS_EMPTY_KEY = "comments-empty"
private const val COMMENTS_HEADER_KEY = "comments-header"
private const val NOW_PLAYING_SECONDS = 4.0
private const val PENDING_ALPHA = 0.55f
private const val COLLAPSED_REPLIES = 2

internal fun commentItemOffset(model: CapDetailModel, commentId: String): Int? {
    val index =
        model.orderedThreads.indexOfFirst { thread ->
            thread.id == commentId || thread.replies.any { it.id == commentId }
        }
    return if (index < 0) null else index + 1 + if (model.showsReactionCounts) 1 else 0
}

private val CapDetailModel.showsReactionCounts: Boolean
    get() = reactionsEnabled && reactionCounts.isNotEmpty()

private const val MAX_LINKS = 50
private const val MAX_LINKIFIED_LENGTH = 20_000
