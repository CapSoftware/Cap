package so.cap.mobile.features.cap

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.os.Build
import android.util.Patterns
import androidx.annotation.StringRes
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.State
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.clipRect
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.CustomAccessibilityAction
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.customActions
import androidx.compose.ui.semantics.liveRegion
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
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp
import androidx.core.net.toUri
import so.cap.kit.CapComment
import so.cap.kit.CapFormat
import so.cap.kit.CapId
import so.cap.kit.DiscussionRow
import so.cap.mobile.R
import so.cap.mobile.app.SessionModel
import so.cap.mobile.app.ToastCenter
import so.cap.mobile.designsystem.Avatar
import so.cap.mobile.designsystem.CapIconButton
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapMenu
import so.cap.mobile.designsystem.CapMenuItem
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.LocalCapEnvironment
import so.cap.mobile.designsystem.monospacedDigit
import so.cap.mobile.designsystem.rememberCapHaptics

internal fun LazyListScope.commentsSection(
    model: CapDetailModel,
    player: CapPlayer?,
    session: SessionModel,
    active: State<String?>,
    pulled: PulledComment,
    appear: Modifier,
) {
    val rows = model.discussion
    if (rows.isEmpty()) {
        item(key = COMMENTS_EMPTY_KEY, contentType = COMMENTS_EMPTY_KEY) {
            EmptyDiscussion(appear)
        }
        return
    }
    itemsIndexed(
        rows,
        key = { _, row -> model.rowKey(row.key) },
        contentType = { _, row -> row::class },
    ) { index, row ->
        val modifier = appear.animateItem()
        when (row) {
            is DiscussionRow.Root ->
                CommentRow(
                    row.thread.root,
                    model,
                    player,
                    session.toasts,
                    active,
                    pulled,
                    modifier,
                    continues = row.thread.replies.isNotEmpty(),
                )
            is DiscussionRow.Reply ->
                CommentRow(
                    row.comment,
                    model,
                    player,
                    session.toasts,
                    active,
                    pulled,
                    modifier,
                    continues = row.continues,
                    rootId = row.rootId,
                )
            is DiscussionRow.MoreReplies -> MoreReplies(row, model, pulled, modifier)
            is DiscussionRow.Answer ->
                AnswerRow(row.root, model, active, pulled, modifier, above = rows[index - 1])
        }
    }
}

internal fun showsCommentOrder(model: CapDetailModel): Boolean = model.orderedThreads.size > 1

@Composable
internal fun CommentOrder(model: CapDetailModel) {
    var choosing by remember { mutableStateOf(false) }
    val order = stringResource(model.commentOrder.title)
    Box {
        CapIconButton(
            CapIcons.Sort,
            stringResource(R.string.comments_sort_label, order),
            onClick = { choosing = true },
            tint = CapTheme.colors.onCanvasSecondary,
        )
        CapMenu(expanded = choosing, onDismiss = { choosing = false }) {
            for (option in CapDetailModel.CommentOrder.entries) {
                CapMenuItem(
                    stringResource(option.title),
                    onClick = {
                        model.commentOrder = option
                        choosing = false
                    },
                    selected = option == model.commentOrder,
                )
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
    toasts: ToastCenter,
    active: State<String?>,
    pulled: PulledComment,
    modifier: Modifier,
    continues: Boolean,
    rootId: String? = null,
) {
    val reply = rootId != null
    val threadId = rootId ?: comment.id
    val colors = CapTheme.colors
    val haptics = rememberCapHaptics()
    val name = personName(model, comment)
    val delivery = model.deliveries[comment.id]
    val time = comment.timestamp?.takeUnless { reply || model.isScreenshot }
    val card = commentCard(comment.id, reply, model, active)
    var menu by remember { mutableStateOf(false) }
    val actions = commentActions(comment, model, toasts)
    val more =
        if (model.isMine(comment)) stringResource(R.string.comment_options_own)
        else stringResource(R.string.viewer_comment_actions, name)
    val line = colors.onCanvas.copy(alpha = if (CapTheme.isDark) 0.22f else 0.14f)
    val inset = if (reply) REPLY_INSET else 0.dp
    val avatar = if (reply) REPLY_AVATAR else ROOT_AVATAR
    Box(modifier.fillMaxWidth()) {
        SwipeToReply(
            enabled = delivery == null && model.commentsEnabled,
            onPull = { pulled.pull(comment.id, threadId, it) },
            onReply = { model.startReply(comment) },
        ) {
            Row(
                Modifier.fillMaxWidth()
                    .drawBehind {
                        drawCard(card, inset, joinsBelow = !continues)
                        val thread = line.fadedBy(pulled.threadShift(threadId))
                        if (reply) drawElbow(thread, continues, REPLY_TOP + avatar / 2)
                        else if (continues) drawStem(thread, ROOT_TOP + ROOT_AVATAR + 4.dp)
                    }
                    .combinedClickable(
                        interactionSource = null,
                        indication = null,
                        enabled = delivery != CapDetailModel.Delivery.Sending,
                        onLongClickLabel = more,
                        onLongClick = {
                            haptics.detent()
                            menu = true
                        },
                        onClick = {},
                    )
                    .semantics(mergeDescendants = true) {
                        customActions = actions.map { action ->
                            CustomAccessibilityAction(action.spoken) {
                                action.run()
                                true
                            }
                        }
                    }
                    .padding(
                        start = MARGIN + inset,
                        end = 12.dp,
                        top = if (reply) REPLY_TOP else ROOT_TOP,
                        bottom = if (continues || reply) 6.dp else 0.dp,
                    ),
                horizontalArrangement = Arrangement.spacedBy(if (reply) 10.dp else GAP),
            ) {
                Avatar(
                    name = comment.author.name.orEmpty().ifBlank { name },
                    imageUrl = comment.author.imageUrl,
                    size = avatar,
                )
                Column(Modifier.weight(1f)) {
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        FlowRow(
                            Modifier.weight(1f).heightIn(min = if (reply) 24.dp else NAME_HEIGHT),
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                            itemVerticalAlignment = Alignment.CenterVertically,
                            verticalArrangement = Arrangement.Center,
                        ) {
                            Text(name, color = colors.onCanvas, style = CapType.control)
                            if (time != null) MomentLink(time, player)
                            CommentStatus(comment, model, delivery)
                        }
                        if (model.isMine(comment) && delivery == null) {
                            Box(
                                Modifier.size(32.dp).clip(CircleShape).clickable(
                                    role = Role.Button
                                ) {
                                    menu = true
                                },
                                contentAlignment = Alignment.Center,
                            ) {
                                Icon(
                                    painterResource(CapIcons.More),
                                    more,
                                    tint = colors.onCanvasSecondary,
                                    modifier = Modifier.size(20.dp),
                                )
                            }
                        }
                    }
                    FoldingText(comment, delivery)
                    if (delivery == CapDetailModel.Delivery.Failed) FailedNote(comment, model)
                }
            }
        }
        Box(Modifier.align(Alignment.BottomStart).padding(start = MARGIN + inset + avatar)) {
            CommentMenu(menu, actions) { menu = false }
        }
    }
}

@Composable
private fun CommentStatus(
    comment: CapComment,
    model: CapDetailModel,
    delivery: CapDetailModel.Delivery?,
) {
    val colors = CapTheme.colors
    if (delivery == CapDetailModel.Delivery.Failed) return
    Text(
        if (delivery != null) stringResource(R.string.comment_sending)
        else CapFormat.relative(comment.createdAt),
        color = colors.onCanvasSecondary,
        style = CapType.secondary,
    )
    if (model.undoableCommentId == comment.id) {
        LinkButton(stringResource(R.string.toast_undo)) { model.undoSend(comment) }
    }
}

@Composable
private fun FailedNote(comment: CapComment, model: CapDetailModel) {
    Row(
        Modifier.semantics { liveRegion = LiveRegionMode.Polite },
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(
            stringResource(R.string.comment_not_sent),
            color = CapTheme.colors.warning,
            style = CapType.secondary,
        )
        LinkButton(stringResource(R.string.home_try_again)) { model.retryComment(comment) }
        LinkButton(stringResource(R.string.comment_delete)) { model.deleteComment(comment) }
    }
}

@Composable
private fun LinkButton(text: String, modifier: Modifier = Modifier, onClick: () -> Unit) {
    Text(
        text,
        modifier =
            modifier
                .clip(RoundedCornerShape(8.dp))
                .clickable(role = Role.Button, onClick = onClick)
                .padding(horizontal = 4.dp, vertical = 6.dp),
        color = CapTheme.colors.link,
        style = CapType.secondary.copy(fontWeight = FontWeight.Medium),
    )
}

@Composable
private fun MomentLink(time: Double, player: CapPlayer?) {
    val colors = CapTheme.colors
    val style = CapType.secondary.copy(fontWeight = FontWeight.Medium).monospacedDigit()
    // A trimmed Cap keeps comments from the part that was cut, and there is nothing left to play.
    if (player == null || time > (player.mediaDuration ?: time) + 1) {
        Text(CapFormat.timestamp(time), color = colors.onCanvasSecondary, style = style)
        return
    }
    val label = stringResource(R.string.comment_play_from, spokenTime(time))
    Text(
        CapFormat.timestamp(time),
        modifier =
            Modifier.clip(RoundedCornerShape(8.dp))
                .clickable(role = Role.Button) { player.seek(time) }
                .clearAndSetSemantics { contentDescription = label }
                .padding(horizontal = 4.dp, vertical = LINK_INSET),
        color = colors.link,
        style = style,
    )
}

@Composable
private fun FoldingText(comment: CapComment, delivery: CapDetailModel.Delivery?) {
    var open by rememberSaveable(comment.id) { mutableStateOf(false) }
    var folds by remember(comment.content) { mutableStateOf(false) }
    val waiting = delivery == CapDetailModel.Delivery.Sending
    LinkifiedText(
        comment.content,
        style = CapType.bodyText.copy(color = CapTheme.colors.onCanvas),
        modifier = Modifier.graphicsLayer { alpha = if (waiting) PENDING_ALPHA else 1f },
        maxLines = if (open) Int.MAX_VALUE else FOLD_LINES,
        onOverflow = { if (!open) folds = it },
    )
    if (folds) {
        LinkButton(
            stringResource(if (open) R.string.comment_show_less else R.string.comment_show_all),
            Modifier.graphicsLayer { translationX = -4.dp.toPx() },
        ) {
            open = !open
        }
    }
}

@Composable
private fun MoreReplies(
    row: DiscussionRow.MoreReplies,
    model: CapDetailModel,
    pulled: PulledComment,
    modifier: Modifier,
) {
    val line = CapTheme.colors.onCanvas.copy(alpha = if (CapTheme.isDark) 0.22f else 0.14f)
    Row(
        modifier
            .fillMaxWidth()
            .drawBehind {
                val thread = line.fadedBy(pulled.threadShift(row.rootId))
                drawElbow(thread, continues = false, 24.dp)
            }
            .padding(start = MARGIN + REPLY_INSET - 4.dp)
    ) {
        LinkButton(
            pluralStringResource(R.plurals.comment_show_more, row.hidden, row.hidden),
            Modifier.heightIn(min = CapTheme.touchTarget).padding(vertical = 8.dp),
        ) {
            model.expandThread(row.rootId)
        }
    }
}

@Composable
private fun AnswerRow(
    root: CapComment,
    model: CapDetailModel,
    active: State<String?>,
    pulled: PulledComment,
    modifier: Modifier,
    above: DiscussionRow,
) {
    val label = stringResource(R.string.comment_reply_to, personName(model, root))
    val waiting = model.deliveries[root.id] != null
    // It belongs to the comment it stands under, and shares its card.
    val reply = above is DiscussionRow.Reply
    val card = commentCard(above.key, reply || above is DiscussionRow.MoreReplies, model, active)
    val inset = if (reply) REPLY_INSET else 0.dp
    Box(
        modifier
            .fillMaxWidth()
            .pulledBy { pulled.shift(above.key) }
            .drawBehind { drawCard(card, inset, joinsAbove = true, foot = ANSWER_FOOT) }
            .padding(start = MARGIN + ROOT_AVATAR + GAP - 8.dp)
    ) {
        // Keeps its place while it can't be used, so nothing moves once the comment has been sent.
        val usable = !waiting && model.commentsEnabled
        Text(
            stringResource(R.string.comment_reply),
            modifier =
                Modifier.clip(RoundedCornerShape(10.dp))
                    .then(
                        if (usable) {
                            Modifier.clickable(role = Role.Button) { model.startReply(root) }
                                .semantics { contentDescription = label }
                        } else {
                            Modifier.graphicsLayer { alpha = 0f }.clearAndSetSemantics {}
                        }
                    )
                    .padding(start = 8.dp, end = 16.dp, top = 6.dp, bottom = 18.dp),
            color = CapTheme.colors.onCanvasSecondary,
            style = CapType.secondary.copy(fontWeight = FontWeight.Medium),
        )
    }
}

private class CommentAction(
    val label: String,
    val icon: Int,
    val detail: String? = null,
    val run: () -> Unit,
) {
    val spoken: String
        get() = if (detail == null) label else "$label. $detail"
}

@Composable
private fun commentActions(
    comment: CapComment,
    model: CapDetailModel,
    toasts: ToastCenter,
): List<CommentAction> {
    val context = LocalContext.current
    val environment = LocalCapEnvironment.current
    val delivery = model.deliveries[comment.id]
    if (delivery == CapDetailModel.Delivery.Sending) return emptyList()
    val sent = delivery == null
    val linkCopied = stringResource(R.string.cap_link_copied)
    return buildList {
        if (sent && model.commentsEnabled) {
            add(
                CommentAction(stringResource(R.string.comment_reply), CapIcons.Reply) {
                    model.startReply(comment)
                }
            )
        }
        if (model.canEdit(comment)) {
            add(
                CommentAction(
                    stringResource(R.string.comment_edit),
                    CapIcons.Edit,
                    detail = stringResource(R.string.comment_edit_detail).takeIf { sent },
                ) {
                    model.startEditing(comment)
                }
            )
        }
        add(
            CommentAction(stringResource(R.string.comment_copy), CapIcons.Copy) {
                copyPlainText(context, R.string.comment_clip_label, comment.content)
            }
        )
        if (sent && CapId.parse(comment.id) != null) {
            add(
                CommentAction(
                    stringResource(R.string.viewer_copy_comment_link),
                    CapIcons.Link,
                ) {
                    val moment = if (model.isScreenshot) 0.0 else comment.timestamp ?: 0.0
                    val link =
                        environment
                            .shareUrl(model.id, moment)
                            .toUri()
                            .buildUpon()
                            .appendQueryParameter("comment", comment.id)
                            .build()
                    copyPlainText(context, R.string.cap_link_clip_label, link.toString())
                    if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) {
                        toasts.show(linkCopied, CapIcons.Link)
                    }
                }
            )
        }
        if (model.isMine(comment)) {
            add(
                CommentAction(
                    stringResource(R.string.comment_delete),
                    CapIcons.Delete,
                ) {
                    model.deleteComment(comment)
                }
            )
        }
    }
}

@Composable
private fun CommentMenu(open: Boolean, actions: List<CommentAction>, onDismiss: () -> Unit) {
    CapMenu(expanded = open, onDismiss = onDismiss) {
        for (action in actions) {
            CapMenuItem(
                action.label,
                onClick = {
                    onDismiss()
                    action.run()
                },
                icon = action.icon,
                detail = action.detail,
            )
        }
    }
}

@Composable
private fun EmptyDiscussion(modifier: Modifier) {
    Text(
        stringResource(R.string.comments_empty),
        modifier = modifier.fillMaxWidth().padding(start = MARGIN, end = MARGIN, top = 16.dp),
        color = CapTheme.colors.onCanvasSecondary,
        style = CapType.bodyText,
        maxLines = 1,
        overflow = TextOverflow.Ellipsis,
    )
}

/** The light a comment stands in: [lift] while the video is there, [glow] when it was asked for. */
private class CommentCard(
    val panel: Color,
    val lift: State<Float>,
    val tint: Color,
    val glow: State<Float>,
)

@Composable
private fun commentCard(
    id: String,
    reply: Boolean,
    model: CapDetailModel,
    active: State<String?>,
): CommentCard {
    val lifted by remember(id, reply, active) { derivedStateOf { active.value == id && !reply } }
    val highlighted = model.highlightedCommentId == id
    val lift = animateFloatAsState(if (lifted) 1f else 0f, CapMotion.smooth())
    val glow = animateFloatAsState(if (highlighted) 1f else 0f, CapMotion.smooth())
    val colors = CapTheme.colors
    val tint = colors.focus.copy(alpha = if (CapTheme.isDark) 0.24f else 0.14f)
    return CommentCard(colors.panel, lift, tint, glow)
}

private fun DrawScope.drawCard(
    card: CommentCard,
    inset: Dp,
    joinsAbove: Boolean = false,
    joinsBelow: Boolean = false,
    foot: Dp = 0.dp,
) {
    drawLight(card.panel, card.lift.value, inset, joinsAbove, joinsBelow, foot)
    drawLight(card.tint, card.glow.value, inset, joinsAbove, joinsBelow, foot)
}

private fun DrawScope.drawLight(
    color: Color,
    amount: Float,
    inset: Dp,
    joinsAbove: Boolean,
    joinsBelow: Boolean,
    foot: Dp,
) {
    if (amount <= 0f) return
    val start = 12.dp.toPx() + inset.toPx()
    val end = 8.dp.toPx()
    val grow = (1f - amount) * 6.dp.toPx()
    val left = (if (layoutDirection == LayoutDirection.Rtl) end else start) + grow
    val corner = 16.dp.toPx()
    val top = if (joinsAbove) -corner else 2.dp.toPx() + grow
    val bottom = if (joinsBelow) size.height + corner else size.height - foot.toPx() - grow
    val width = size.width - start - end - grow * 2
    clipRect(
        left = 0f,
        top = if (joinsAbove) 0f else -Float.MAX_VALUE,
        right = size.width,
        bottom = if (joinsBelow) size.height else Float.MAX_VALUE,
    ) {
        drawRoundRect(
            color.copy(alpha = color.alpha * amount.coerceIn(0f, 1f)),
            Offset(left, top),
            Size(width, (bottom - top).coerceAtLeast(0f)),
            CornerRadius(corner),
        )
    }
}

/** The line that joins a thread would stay behind a comment that is pulled aside. */
private fun Color.fadedBy(shift: Float): Color =
    if (shift <= 0f) this else copy(alpha = alpha * (1f - shift / LINE_REACH).coerceAtLeast(0f))

private fun DrawScope.stemX(): Float {
    val x = MARGIN.toPx() + ROOT_AVATAR.toPx() / 2
    return if (layoutDirection == LayoutDirection.Rtl) size.width - x else x
}

private fun DrawScope.drawStem(color: Color, from: Dp) {
    val x = stemX()
    drawLine(color, Offset(x, from.toPx()), Offset(x, size.height), 1.5.dp.toPx())
}

private fun DrawScope.drawElbow(color: Color, continues: Boolean, at: Dp) {
    val x = stemX()
    val y = at.toPx()
    val stroke = 1.5.dp.toPx()
    val radius = 12.dp.toPx()
    val ahead = if (layoutDirection == LayoutDirection.Rtl) -1f else 1f
    val reach = (MARGIN + REPLY_INSET - 4.dp).toPx() - (MARGIN + ROOT_AVATAR / 2).toPx()
    val end = x + reach * ahead
    // A stroked path would be drawn through a mask, in a pass of its own for every frame.
    drawLine(color, Offset(x, 0f), Offset(x, if (continues) size.height else y - radius), stroke)
    drawArc(
        color,
        startAngle = if (ahead > 0) 90f else 0f,
        sweepAngle = 90f,
        useCenter = false,
        topLeft = Offset(if (ahead > 0) x else x - radius * 2, y - radius * 2),
        size = Size(radius * 2, radius * 2),
        style = Stroke(stroke),
    )
    drawLine(color, Offset(x + radius * ahead, y), Offset(end, y), stroke)
}

@Composable
internal fun LinkifiedText(
    text: String,
    style: TextStyle,
    modifier: Modifier = Modifier,
    maxLines: Int = Int.MAX_VALUE,
    onOverflow: (Boolean) -> Unit = {},
) {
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
    Text(
        linked,
        modifier = modifier,
        style = style,
        maxLines = maxLines,
        overflow = TextOverflow.Ellipsis,
        onTextLayout = { onOverflow(it.hasVisualOverflow) },
    )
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

internal val MARGIN = 20.dp
internal val ROOT_AVATAR = 32.dp
internal val ROOT_TOP = 8.dp
private val NAME_HEIGHT = 32.dp
private val LINK_INSET = 6.dp

/** The name and the first line of a comment, with a little air under it. */
internal fun Density.firstComment(): Float =
    (ROOT_TOP + 6.dp).toPx() +
        maxOf(NAME_HEIGHT.toPx(), lineOf(CapType.secondary) + (LINK_INSET * 2).toPx()) +
        lineOf(CapType.bodyText)

private val GAP = 12.dp
private val REPLY_AVATAR = 24.dp
private val REPLY_INSET = 44.dp
private val REPLY_TOP = 6.dp
private val ANSWER_FOOT = 8.dp
private const val LINE_REACH = 24f
private const val COMMENTS_EMPTY_KEY = "comments-empty"
private const val PENDING_ALPHA = 0.6f
private const val FOLD_LINES = 8
private const val MAX_LINKS = 50
private const val MAX_LINKIFIED_LENGTH = 20_000
