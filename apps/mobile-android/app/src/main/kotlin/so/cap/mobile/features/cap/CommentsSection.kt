package so.cap.mobile.features.cap

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.os.Build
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
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.relocation.BringIntoViewRequester
import androidx.compose.foundation.relocation.bringIntoViewRequester
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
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
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.CustomAccessibilityAction
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.customActions
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.LinkAnnotation
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.TextLinkStyles
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.unit.dp
import androidx.core.net.toUri
import so.cap.kit.CapComment
import so.cap.kit.CapFormat
import so.cap.kit.CapId
import so.cap.kit.CommentThread
import so.cap.mobile.R
import so.cap.mobile.app.ToastCenter
import so.cap.mobile.designsystem.Avatar
import so.cap.mobile.designsystem.CapPrimaryButton
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.EmptyState
import so.cap.mobile.designsystem.LocalCapEnvironment

internal fun LazyListScope.commentsSection(
    model: CapDetailModel,
    player: CapPlayer?,
    revealedCommentId: String?,
    toasts: ToastCenter,
    showCounts: Boolean,
) {
    if (showCounts) {
        item(key = REACTION_COUNTS_KEY) {
            ReactionCounts(model, player, Modifier.padding(horizontal = CapTheme.spacing))
        }
    }
    if (model.hasOtherDraft) {
        item(key = OTHER_DRAFT_KEY) {
            TextButton(
                onClick = model::switchDraft,
                enabled = !model.isSendingComment,
                modifier = Modifier.padding(horizontal = CapTheme.spacing),
            ) {
                Text(stringResource(R.string.comment_switch_draft), style = CapType.control)
            }
        }
    }
    val threads = model.orderedThreads
    if (threads.isEmpty()) {
        item(key = COMMENTS_EMPTY_KEY) {
            EmptyState(
                icon = R.drawable.ic_forum,
                title = stringResource(R.string.comments_empty_title),
                modifier = Modifier.padding(vertical = 12.dp),
                description =
                    stringResource(
                        if (player == null) R.string.viewer_untimed_comment
                        else R.string.comments_empty_message
                    ),
            )
        }
        return
    }
    items(threads, key = { it.id }) { thread ->
        val context = LocalContext.current
        val environment = LocalCapEnvironment.current
        val linkCopied = stringResource(R.string.cap_link_copied)
        ThreadView(
            thread,
            model,
            player,
            revealedCommentId,
            Modifier.padding(horizontal = CapTheme.spacing),
        ) { id ->
            val link =
                environment
                    .shareUrl(
                        model.id,
                        if (model.isScreenshot) 0.0 else thread.root.timestamp ?: 0.0,
                    )
                    .toUri()
                    .buildUpon()
                    .appendQueryParameter("comment", id)
                    .build()
            copyPlainText(context, R.string.cap_link_clip_label, link.toString())
            if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) {
                toasts.show(linkCopied, R.drawable.ic_link)
            }
        }
    }
}

@Composable
internal fun CommentSort(model: CapDetailModel) {
    var sorting by remember { mutableStateOf(false) }
    val order = stringResource(model.commentOrder.title)
    val sortLabel = stringResource(R.string.comments_sort_label, order)
    Box {
        IconButton(onClick = { sorting = true }, modifier = Modifier.size(CapTheme.touchTarget)) {
            Icon(
                painterResource(R.drawable.ic_more_horiz),
                contentDescription = sortLabel,
                tint = CapTheme.colors.onCanvas,
            )
        }
        DropdownMenu(expanded = sorting, onDismissRequest = { sorting = false }) {
            for (option in CapDetailModel.CommentOrder.entries) {
                DropdownMenuItem(
                    text = { Text(stringResource(option.title), style = CapType.control) },
                    onClick = {
                        model.commentOrder = option
                        sorting = false
                    },
                    trailingIcon =
                        if (option == model.commentOrder) {
                            { Icon(painterResource(R.drawable.ic_cap_check), null) }
                        } else null,
                )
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
    onCopyLink: (String) -> Unit,
) {
    Column(modifier, verticalArrangement = Arrangement.spacedBy(6.dp)) {
        CommentRow(thread.root, model, player, isReply = false, revealedCommentId, onCopyLink)
        if (thread.replies.isEmpty()) return@Column
        var expanded by rememberSaveable { mutableStateOf(false) }
        val highlightsAReply = thread.replies.any { it.id == model.highlightedCommentId }
        LaunchedEffect(highlightsAReply) { if (highlightsAReply) expanded = true }
        val showAll = expanded || thread.replies.size <= COLLAPSED_REPLIES + 1 || highlightsAReply
        val visible = if (showAll) thread.replies else thread.replies.take(COLLAPSED_REPLIES)
        Column(
            Modifier.padding(start = if (LocalDensity.current.fontScale >= 1.5f) 12.dp else 48.dp),
            verticalArrangement = Arrangement.spacedBy(4.dp),
        ) {
            for (reply in visible) {
                CommentRow(reply, model, player, isReply = true, revealedCommentId, onCopyLink)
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

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun CommentRow(
    comment: CapComment,
    model: CapDetailModel,
    player: CapPlayer?,
    isReply: Boolean,
    revealedCommentId: String?,
    onCopyLink: (String) -> Unit,
) {
    val context = LocalContext.current
    val reveal = remember { BringIntoViewRequester() }
    val isRevealed = revealedCommentId == comment.id
    LaunchedEffect(isRevealed) { if (isRevealed) reveal.bringIntoView() }
    val haptics = LocalHapticFeedback.current
    val secondary = CapTheme.colors.onCanvasSecondary
    val accent = CapTheme.colors.link
    val authorName =
        comment.author.name?.trim()?.ifEmpty { null } ?: stringResource(R.string.comment_anonymous)
    val timestamp = comment.timestamp?.takeUnless { isReply || model.isScreenshot }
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
            tween(160),
        )
    val canReply = model.commentsEnabled && !isPending
    val largeText = LocalDensity.current.fontScale >= 1.5f
    val replyLabel = stringResource(R.string.comment_reply)
    val replyToLabel = stringResource(R.string.comment_reply_to, authorName)
    var menu by remember { mutableStateOf(false) }
    var confirmingDelete by remember { mutableStateOf(false) }
    val isMine = model.isMine(comment)
    val deleteLabel = stringResource(R.string.comment_delete)
    val copyLabel = stringResource(R.string.comment_copy)
    val linkLabel = stringResource(R.string.viewer_copy_comment_link)
    val canLink = !isPending && CapId.parse(comment.id) != null
    val playLabel =
        timestamp
            ?.takeIf { player != null }
            ?.let {
                stringResource(R.string.comment_play_from, spokenTime(it))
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
                        if (canLink) {
                            add(
                                CustomAccessibilityAction(linkLabel) {
                                    onCopyLink(comment.id)
                                    true
                                }
                            )
                        }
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
                .padding(horizontal = 4.dp, vertical = 2.dp),
            horizontalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            if (!largeText) {
                Avatar(
                    name = authorName,
                    imageUrl = comment.author.imageUrl,
                    modifier = Modifier.padding(top = 6.dp),
                    size = 36.dp,
                )
            }
            Column(Modifier.weight(1f)) {
                FlowRow(
                    Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    Text(
                        authorName,
                        modifier = Modifier.align(Alignment.CenterVertically),
                        style = CapType.control,
                        color = CapTheme.colors.onCanvas,
                    )
                    if (timestamp != null) {
                        if (playLabel != null) {
                            TimestampChip(timestamp, playLabel, nowPlaying, onClick = play)
                        } else {
                            Text(
                                CapFormat.timestamp(timestamp),
                                color = secondary,
                                style = CapType.secondary,
                            )
                        }
                    }
                    Text(
                        if (isPending) stringResource(R.string.comment_sending)
                        else CapFormat.relative(comment.createdAt),
                        modifier = Modifier.align(Alignment.CenterVertically),
                        color = secondary,
                        style = CapType.secondary,
                    )
                    if (canReply && !isReply && !largeText) {
                        TextButton(
                            onClick = { model.startReply(comment) },
                            modifier =
                                Modifier.defaultMinSize(CapTheme.touchTarget, CapTheme.touchTarget)
                                    .semantics { contentDescription = replyToLabel },
                        ) {
                            Text(
                                replyLabel,
                                modifier = Modifier.clearAndSetSemantics {},
                                color = accent,
                                style = CapType.control,
                            )
                        }
                    }
                    if (!isPending && (isReply || isMine)) {
                        IconButton(
                            onClick = { menu = true },
                            modifier = Modifier.size(CapTheme.touchTarget),
                        ) {
                            Icon(
                                painterResource(R.drawable.ic_more_horiz),
                                stringResource(R.string.viewer_comment_actions, authorName),
                                tint = secondary,
                            )
                        }
                    }
                }
                LinkifiedText(
                    comment.content,
                    style = CapType.bodyText.copy(color = CapTheme.colors.onCanvas),
                )
                if (canReply && !isReply && largeText) {
                    CapPrimaryButton(
                        modifier =
                            Modifier.fillMaxWidth().padding(top = 12.dp).semantics {
                                contentDescription = replyToLabel
                            },
                        onClick = { model.startReply(comment) },
                    ) {
                        Text(
                            replyLabel,
                            style = CapType.control,
                            modifier = Modifier.clearAndSetSemantics {},
                        )
                    }
                }
            }
        }
        DropdownMenu(expanded = menu, onDismissRequest = { menu = false }) {
            if (canLink) {
                DropdownMenuItem(
                    text = { Text(linkLabel) },
                    leadingIcon = { Icon(painterResource(R.drawable.ic_link), null) },
                    onClick = {
                        menu = false
                        onCopyLink(comment.id)
                    },
                )
            }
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
private fun TimestampChip(time: Double, label: String, isActive: Boolean, onClick: () -> Unit) {
    Box(
        modifier =
            Modifier.defaultMinSize(CapTheme.touchTarget, CapTheme.touchTarget)
                .clip(RoundedCornerShape(8.dp))
                .background(if (isActive) CapTheme.colors.panel else Color.Transparent)
                .clickable(role = Role.Button, onClick = onClick)
                .semantics { contentDescription = label }
                .padding(horizontal = 4.dp),
        contentAlignment = Alignment.Center,
    ) {
        Text(
            CapFormat.timestamp(time),
            modifier = Modifier.clearAndSetSemantics {},
            color = CapTheme.colors.link,
            style = CapType.timeLink,
        )
    }
}

@Composable
internal fun LinkifiedText(text: String, style: TextStyle, modifier: Modifier = Modifier) {
    val accent = CapTheme.colors.link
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
private const val OTHER_DRAFT_KEY = "other-draft"
private const val COMMENTS_EMPTY_KEY = "comments-empty"
private const val NOW_PLAYING_SECONDS = 4.0
private const val PENDING_ALPHA = 0.55f
private const val COLLAPSED_REPLIES = 2

internal fun commentThreadIndex(model: CapDetailModel, commentId: String): Int? =
    model.orderedThreads
        .indexOfFirst { thread ->
            thread.id == commentId || thread.replies.any { it.id == commentId }
        }
        .takeIf { it >= 0 }
        ?.let { if (model.hasOtherDraft) it + 1 else it }

private const val MAX_LINKS = 50
private const val MAX_LINKIFIED_LENGTH = 20_000
