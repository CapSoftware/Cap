package so.cap.mobile.features.cap

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.os.Build
import android.util.Patterns
import androidx.annotation.StringRes
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.Canvas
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
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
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
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.Stroke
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
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.core.net.toUri
import kotlin.math.abs
import so.cap.kit.CapComment
import so.cap.kit.CapFormat
import so.cap.kit.CapId
import so.cap.kit.DiscussionRow
import so.cap.mobile.R
import so.cap.mobile.app.SessionModel
import so.cap.mobile.app.ToastCenter
import so.cap.mobile.designsystem.Avatar
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapPrimaryButton
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.LocalCapEnvironment
import so.cap.mobile.designsystem.monospacedDigit

internal fun LazyListScope.commentsSection(
    model: CapDetailModel,
    player: CapPlayer?,
    session: SessionModel,
    active: State<String?>,
    appear: Modifier,
) {
    val rows = model.discussion
    if (rows.isEmpty()) {
        item(key = COMMENTS_EMPTY_KEY, contentType = COMMENTS_EMPTY_KEY) {
            EmptyDiscussion(model, player, session, appear)
        }
        return
    }
    if (showsCommentOrder(model)) {
        item(key = ORDER_KEY, contentType = ORDER_KEY) { CommentOrderRow(model, appear) }
    }
    items(rows, key = { model.rowKey(it.key) }, contentType = { it::class }) { row ->
        val modifier = appear.animateItem()
        when (row) {
            is DiscussionRow.Root ->
                CommentRow(
                    row.thread.root,
                    model,
                    player,
                    session.toasts,
                    active,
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
                    modifier,
                    continues = row.continues,
                    reply = true,
                )
            is DiscussionRow.MoreReplies -> MoreReplies(row, model, modifier)
            is DiscussionRow.Answer -> AnswerRow(row.root, model, modifier)
        }
    }
}

internal fun showsCommentOrder(model: CapDetailModel): Boolean = model.orderedThreads.size > 1

@Composable
private fun CommentOrderRow(model: CapDetailModel, modifier: Modifier) {
    var choosing by remember { mutableStateOf(false) }
    val colors = CapTheme.colors
    val order = stringResource(model.commentOrder.title)
    val label = stringResource(R.string.comments_sort_label, order)
    Row(
        modifier.fillMaxWidth().padding(horizontal = 12.dp),
        horizontalArrangement = Arrangement.End,
    ) {
        Box {
            Row(
                Modifier.heightIn(min = CapTheme.touchTarget)
                    .clip(RoundedCornerShape(12.dp))
                    .clickable(role = Role.Button) { choosing = true }
                    .clearAndSetSemantics { contentDescription = label }
                    .padding(horizontal = 8.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(4.dp),
            ) {
                Text(order, color = colors.onCanvasSecondary, style = CapType.secondary)
                Icon(
                    painterResource(R.drawable.ic_cap_chevron_down),
                    null,
                    tint = colors.onCanvasSecondary,
                    modifier = Modifier.size(18.dp),
                )
            }
            DropdownMenu(expanded = choosing, onDismissRequest = { choosing = false }) {
                for (option in CapDetailModel.CommentOrder.entries) {
                    DropdownMenuItem(
                        text = { Text(stringResource(option.title), style = CapType.bodyText) },
                        onClick = {
                            model.commentOrder = option
                            choosing = false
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
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun CommentRow(
    comment: CapComment,
    model: CapDetailModel,
    player: CapPlayer?,
    toasts: ToastCenter,
    active: State<String?>,
    modifier: Modifier,
    continues: Boolean,
    reply: Boolean = false,
) {
    val colors = CapTheme.colors
    val haptics = rememberCapHaptics()
    val name = personName(model, comment)
    val delivery = model.deliveries[comment.id]
    val time = comment.timestamp?.takeUnless { reply || model.isScreenshot }
    val lifted by
        remember(comment.id, active) { derivedStateOf { active.value == comment.id && !reply } }
    val highlighted = model.highlightedCommentId == comment.id
    val lift = animateFloatAsState(if (lifted) 1f else 0f, CapMotion.smooth())
    val glow = animateFloatAsState(if (highlighted) 1f else 0f, CapMotion.smooth())
    var menu by remember { mutableStateOf(false) }
    val actions = commentActions(comment, model, player, toasts, time)
    val more = stringResource(R.string.viewer_comment_actions, name)
    val line = colors.onCanvas.copy(alpha = if (CapTheme.isDark) 0.22f else 0.14f)
    val panel = colors.panel
    val tint = colors.focus.copy(alpha = if (CapTheme.isDark) 0.24f else 0.14f)
    val inset = if (reply) REPLY_INSET else 0.dp
    val avatar = if (reply) REPLY_AVATAR else ROOT_AVATAR
    Box(modifier.fillMaxWidth()) {
        SwipeToReply(
            enabled = delivery == null && model.commentsEnabled,
            onReply = { model.startReply(comment) },
        ) {
            Row(
                Modifier.fillMaxWidth()
                    .drawBehind {
                        drawLift(panel, lift.value, inset)
                        drawLift(tint, glow.value, inset)
                        if (reply) drawElbow(line, continues, REPLY_TOP + avatar / 2)
                        else if (continues) drawStem(line, ROOT_TOP + ROOT_AVATAR + 4.dp)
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
                            CustomAccessibilityAction(action.label) {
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
                            Modifier.weight(1f).heightIn(min = if (reply) 24.dp else 32.dp),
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
                                    painterResource(R.drawable.ic_more_horiz),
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
            color = MaterialTheme.colorScheme.error,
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
    if (player == null) {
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
                .padding(horizontal = 4.dp, vertical = 6.dp),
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
private fun MoreReplies(row: DiscussionRow.MoreReplies, model: CapDetailModel, modifier: Modifier) {
    val line = CapTheme.colors.onCanvas.copy(alpha = if (CapTheme.isDark) 0.22f else 0.14f)
    Row(
        modifier
            .fillMaxWidth()
            .drawBehind { drawElbow(line, continues = false, 24.dp) }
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
private fun AnswerRow(root: CapComment, model: CapDetailModel, modifier: Modifier) {
    val label = stringResource(R.string.comment_reply_to, personName(model, root))
    val waiting = model.deliveries[root.id] != null
    Box(modifier.fillMaxWidth().padding(start = MARGIN + ROOT_AVATAR + GAP - 8.dp)) {
        if (waiting || !model.commentsEnabled) return@Box
        Text(
            stringResource(R.string.comment_reply),
            modifier =
                Modifier.clip(RoundedCornerShape(10.dp))
                    .clickable(role = Role.Button) { model.startReply(root) }
                    .semantics { contentDescription = label }
                    .padding(start = 8.dp, end = 16.dp, top = 6.dp, bottom = 18.dp),
            color = CapTheme.colors.onCanvasSecondary,
            style = CapType.secondary.copy(fontWeight = FontWeight.Medium),
        )
    }
}

private class CommentAction(
    val label: String,
    val icon: Int,
    val destructive: Boolean = false,
    val run: () -> Unit,
)

@Composable
private fun commentActions(
    comment: CapComment,
    model: CapDetailModel,
    player: CapPlayer?,
    toasts: ToastCenter,
    time: Double?,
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
                CommentAction(stringResource(R.string.comment_reply), R.drawable.ic_reply) {
                    model.startReply(comment)
                }
            )
        }
        if (model.canEdit(comment)) {
            add(
                CommentAction(stringResource(R.string.comment_edit), R.drawable.ic_cap_edit) {
                    model.startEditing(comment)
                }
            )
        }
        add(
            CommentAction(stringResource(R.string.comment_copy), R.drawable.ic_cap_copy) {
                copyPlainText(context, R.string.comment_clip_label, comment.content)
            }
        )
        if (sent && CapId.parse(comment.id) != null) {
            add(
                CommentAction(
                    stringResource(R.string.viewer_copy_comment_link),
                    R.drawable.ic_link,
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
                        toasts.show(linkCopied, R.drawable.ic_link)
                    }
                }
            )
        }
        if (time != null && player != null) {
            add(
                CommentAction(
                    stringResource(R.string.comment_play_from, CapFormat.timestamp(time)),
                    R.drawable.ic_cap_play,
                ) {
                    player.seek(time)
                }
            )
        }
        if (model.isMine(comment)) {
            add(
                CommentAction(
                    stringResource(R.string.comment_delete),
                    R.drawable.ic_delete,
                    destructive = true,
                ) {
                    model.deleteComment(comment)
                }
            )
        }
    }
}

@Composable
private fun CommentMenu(open: Boolean, actions: List<CommentAction>, onDismiss: () -> Unit) {
    val destructive = MaterialTheme.colorScheme.error
    DropdownMenu(expanded = open, onDismissRequest = onDismiss) {
        for (action in actions) {
            val color = if (action.destructive) destructive else CapTheme.colors.onCanvas
            DropdownMenuItem(
                text = { Text(action.label, color = color, style = CapType.bodyText) },
                leadingIcon = {
                    Icon(
                        painterResource(action.icon),
                        null,
                        tint = color,
                        modifier = Modifier.size(20.dp),
                    )
                },
                onClick = {
                    onDismiss()
                    action.run()
                },
            )
        }
    }
}

@Composable
private fun EmptyDiscussion(
    model: CapDetailModel,
    player: CapPlayer?,
    session: SessionModel,
    modifier: Modifier,
) {
    val colors = CapTheme.colors
    val second by
        remember(player) {
            derivedStateOf { (player?.scrubTime ?: player?.currentTime ?: 0.0).toInt().toDouble() }
        }
    val moment = if (player != null) model.feedbackTimestamp(second) else null
    Column(
        modifier.fillMaxWidth().padding(horizontal = 32.dp, vertical = 28.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        val user = session.bootstrap?.user
        Column(horizontalAlignment = Alignment.CenterHorizontally) {
            Avatar(
                user?.displayName.orEmpty().ifBlank { stringResource(R.string.viewer_you) },
                user?.imageUrl,
                size = 44.dp,
            )
            if (player != null) RulerSketch()
        }
        Text(
            stringResource(R.string.comments_empty_title),
            modifier = Modifier.padding(top = 18.dp),
            color = colors.onCanvas,
            style = CapType.panelHeading.copy(fontSize = 22.sp, lineHeight = 28.sp),
            textAlign = TextAlign.Center,
        )
        Text(
            stringResource(
                if (player == null) R.string.viewer_untimed_comment
                else R.string.comments_empty_message
            ),
            modifier = Modifier.padding(top = 6.dp).width(300.dp),
            color = colors.onCanvasSecondary,
            style = CapType.bodyText,
            textAlign = TextAlign.Center,
        )
        CapPrimaryButton(
            onClick = model::requestComposer,
            modifier = Modifier.padding(top = 18.dp),
            height = 48.dp,
        ) {
            Text(
                if (moment == null) stringResource(R.string.comments_empty_action)
                else stringResource(R.string.comments_empty_action_at, CapFormat.timestamp(moment)),
                style = CapType.control.monospacedDigit(),
            )
        }
    }
}

@Composable
private fun RulerSketch() {
    val colors = CapTheme.colors
    val tick = colors.onCanvas.copy(alpha = 0.22f)
    val hand = colors.playhead
    Canvas(Modifier.padding(top = 4.dp).size(width = 184.dp, height = 26.dp)) {
        val step = size.width / 24
        val stroke = 1.5.dp.toPx()
        for (index in 0..24) {
            val x = index * step
            val tall = index % 6 == 0
            val fade = 1f - abs(index - 12) / 14f
            drawLine(
                tick.copy(alpha = tick.alpha * fade),
                Offset(x, 6.dp.toPx()),
                Offset(x, if (tall) 20.dp.toPx() else 14.dp.toPx()),
                stroke,
                StrokeCap.Round,
            )
        }
        drawLine(
            hand,
            Offset(size.width / 2, 2.dp.toPx()),
            Offset(size.width / 2, size.height - 1.dp.toPx()),
            2.5.dp.toPx(),
            StrokeCap.Round,
        )
    }
}

private fun DrawScope.drawLift(color: Color, amount: Float, inset: Dp) {
    if (amount <= 0f) return
    val start = 12.dp.toPx() + inset.toPx()
    val end = 8.dp.toPx()
    val grow = (1f - amount) * 6.dp.toPx()
    val left = if (layoutDirection == LayoutDirection.Rtl) end else start
    val top = 2.dp.toPx() + grow
    drawRoundRect(
        color.copy(alpha = color.alpha * amount.coerceIn(0f, 1f)),
        Offset(left + grow, top),
        Size(size.width - start - end - grow * 2, (size.height - top - grow).coerceAtLeast(0f)),
        CornerRadius(16.dp.toPx()),
    )
}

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
    val path =
        Path().apply {
            moveTo(x, 0f)
            lineTo(x, y - radius)
            quadraticTo(x, y, x + radius * ahead, y)
            lineTo(x + reach * ahead, y)
        }
    drawPath(path, color, style = Stroke(stroke))
    if (continues) drawLine(color, Offset(x, y - radius), Offset(x, size.height), stroke)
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
private val GAP = 12.dp
private val REPLY_AVATAR = 24.dp
private val REPLY_INSET = 44.dp
private val REPLY_TOP = 6.dp
private const val ORDER_KEY = "comment-order"
private const val COMMENTS_EMPTY_KEY = "comments-empty"
private const val PENDING_ALPHA = 0.6f
private const val FOLD_LINES = 8
private const val MAX_LINKS = 50
private const val MAX_LINKIFIED_LENGTH = 20_000
