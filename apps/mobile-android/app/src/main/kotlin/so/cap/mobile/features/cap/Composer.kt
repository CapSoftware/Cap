package so.cap.mobile.features.cap

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.isImeVisible
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.IconButtonDefaults
import androidx.compose.material3.Text
import androidx.compose.material3.TextField
import androidx.compose.material3.TextFieldDefaults
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.platform.LocalSoftwareKeyboardController
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import so.cap.kit.CapFormat
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType

internal val COMMENT_FIELD_HEIGHT = TextFieldDefaults.MinHeight
internal val COMMENT_PADDING = 8.dp

internal fun canStackComposerRows(height: Dp): Boolean =
    height >= COMMENT_FIELD_HEIGHT + CapTheme.touchTarget

@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun CommentComposer(
    model: CapDetailModel,
    player: CapPlayer?,
    onFocusChange: (Boolean) -> Unit,
    modifier: Modifier = Modifier,
    compactReply: Boolean = false,
    editorOnly: Boolean = false,
) {
    val focusManager = LocalFocusManager.current
    val keyboard = LocalSoftwareKeyboardController.current
    val focus = remember { FocusRequester() }
    var focused by remember { mutableStateOf(false) }
    var autoPin by rememberSaveable(model.id.rawValue) { mutableStateOf(true) }
    val canSend = model.draft.isNotBlank() && !model.isSendingComment
    val reply = model.replyingTo
    val fallback = stringResource(R.string.composer_reply_fallback)
    val name = reply?.author?.name?.takeIf { it.isNotBlank() } ?: fallback
    val placeholder =
        if (reply != null) {
            stringResource(R.string.composer_reply, name)
        } else stringResource(R.string.viewer_comment)
    val colors = CapTheme.colors
    val shape = RoundedCornerShape(16.dp)
    fun reconcilePin() {
        val end = player?.mediaDuration ?: return
        val pinned = model.composerTimestamp ?: return
        if (pinned > end) model.composerTimestamp = model.feedbackTimestamp(end)
    }
    LaunchedEffect(model, player?.mediaDuration, model.composerTimestamp) { reconcilePin() }
    LaunchedEffect(reply?.id) {
        if (reply != null) {
            focus.requestFocus()
            keyboard?.show()
        }
    }
    BoxWithConstraints(
        modifier
            .fillMaxWidth()
            .then(if (editorOnly) Modifier.fillMaxHeight() else Modifier)
            .padding(
                horizontal = if (editorOnly) 8.dp else 16.dp,
                vertical = if (editorOnly) 0.dp else COMMENT_PADDING,
            )
            .clip(shape)
            .background(colors.panel)
            .border(
                if (focused) 2.dp else 1.dp,
                if (focused) colors.focus else colors.onCanvas.copy(alpha = 0.08f),
                shape,
            )
            .padding(horizontal = 4.dp),
        contentAlignment = Alignment.Center,
    ) {
        val feedback =
            if (reply == null && player != null) {
                model.feedbackTimestamp(player.scrubTime ?: player.currentTime)
            } else null
        val preview = if (autoPin && !focused && model.draft.isEmpty()) feedback else null
        val shown = if (reply == null) model.composerTimestamp ?: preview else null
        val hasTime = shown != null || feedback != null
        val measure = rememberTextMeasurer()
        val timeWidth =
            if (shown != null) {
                val text = CapFormat.timestamp(shown)
                val pixels = measure.measure(text, style = CapType.timeLink).size.width
                with(LocalDensity.current) { pixels.toDp() } + 44.dp
            } else CapTheme.touchTarget
        val singleRow = focused && WindowInsets.isImeVisible && !canStackComposerRows(maxHeight)
        val stacked =
            hasTime && !singleRow && maxWidth - timeWidth < 160.dp * LocalDensity.current.fontScale
        val iconOnly = singleRow && maxWidth - timeWidth < CapTheme.touchTarget * 2 + 32.dp
        val timeToggle: @Composable () -> Unit = {
            TimestampToggle(shown, feedback, iconOnly) {
                autoPin = it != null
                model.composerTimestamp = it
            }
        }
        Column {
            if (reply != null && !compactReply && !singleRow) {
                Row(
                    Modifier.fillMaxWidth().padding(start = 12.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    Icon(
                        painterResource(CapIcons.Reply),
                        null,
                        tint = colors.onCanvasSecondary,
                        modifier = Modifier.size(16.dp),
                    )
                    Text(
                        stringResource(R.string.composer_replying_to, name),
                        modifier = Modifier.weight(1f),
                        color = colors.onCanvasSecondary,
                        style = CapType.secondary,
                        maxLines = 2,
                        overflow = TextOverflow.Ellipsis,
                    )
                    CancelReplyButton(model)
                }
            } else if (stacked) {
                timeToggle()
            }
            Row(verticalAlignment = Alignment.CenterVertically) {
                if (reply != null && !compactReply && singleRow) CancelReplyButton(model)
                if (hasTime && !stacked) timeToggle()
                TextField(
                    value = model.draft,
                    onValueChange = { model.draft = it.clippedToComment() },
                    modifier =
                        Modifier.weight(1f).focusRequester(focus).onFocusChanged { state ->
                            if (state.isFocused && !focused) {
                                if (
                                    reply == null &&
                                        autoPin &&
                                        model.draft.isEmpty() &&
                                        player != null
                                ) {
                                    model.beginComposing(player.currentTime)
                                }
                                player?.player?.pause()
                            }
                            focused = state.isFocused
                            onFocusChange(state.isFocused)
                        },
                    placeholder = {
                        Text(
                            placeholder,
                            style = CapType.bodyText,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                    },
                    textStyle = CapType.bodyText,
                    colors =
                        TextFieldDefaults.colors(
                            focusedTextColor = colors.onCanvas,
                            unfocusedTextColor = colors.onCanvas,
                            focusedPlaceholderColor = colors.onCanvasSecondary,
                            unfocusedPlaceholderColor = colors.onCanvasSecondary,
                            focusedContainerColor = Color.Transparent,
                            unfocusedContainerColor = Color.Transparent,
                            focusedIndicatorColor = Color.Transparent,
                            unfocusedIndicatorColor = Color.Transparent,
                        ),
                    maxLines = if (compactReply || singleRow) 1 else 3,
                )
                val label =
                    stringResource(
                        if (reply == null) R.string.composer_send else R.string.composer_send_reply
                    )
                IconButton(
                    onClick = {
                        focusManager.clearFocus()
                        reconcilePin()
                        model.sendComment()
                        autoPin = true
                    },
                    enabled = canSend,
                    modifier =
                        Modifier.size(CapTheme.touchTarget).semantics {
                            contentDescription = label
                        },
                    colors =
                        IconButtonDefaults.iconButtonColors(
                            containerColor = colors.action,
                            contentColor = colors.onAction,
                            disabledContainerColor = colors.link.copy(alpha = 0.08f),
                            disabledContentColor = colors.onCanvasSecondary,
                        ),
                ) {
                    if (model.isSendingComment) {
                        CircularProgressIndicator(
                            modifier = Modifier.size(20.dp).clearAndSetSemantics {},
                            strokeWidth = 2.dp,
                        )
                    } else {
                        Icon(
                            painterResource(CapIcons.ArrowUp),
                            contentDescription = null,
                            modifier = Modifier.size(22.dp),
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun CancelReplyButton(model: CapDetailModel) {
    IconButton(onClick = model::cancelReply, modifier = Modifier.size(CapTheme.touchTarget)) {
        Icon(
            painterResource(CapIcons.Close),
            contentDescription = stringResource(R.string.composer_cancel_reply),
            tint = CapTheme.colors.onCanvasSecondary,
            modifier = Modifier.size(20.dp),
        )
    }
}

@Composable
private fun TimestampToggle(
    shown: Double?,
    feedback: Double?,
    iconOnly: Boolean,
    onChange: (Double?) -> Unit,
) {
    val time = shown ?: feedback ?: return
    val label =
        if (shown != null) {
            stringResource(R.string.composer_pinned_to, spokenTime(time))
        } else stringResource(R.string.composer_pin_to, spokenTime(time))
    Row(
        Modifier.defaultMinSize(CapTheme.touchTarget, CapTheme.touchTarget)
            .clip(CircleShape)
            .clickable(
                role = Role.Button,
                onClickLabel =
                    if (shown != null) stringResource(R.string.composer_unpin) else label,
            ) {
                onChange(if (shown != null) null else feedback)
            }
            .semantics { contentDescription = label }
            .padding(horizontal = 10.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(4.dp),
    ) {
        if (shown != null && !iconOnly) {
            Text(
                CapFormat.timestamp(shown),
                modifier = Modifier.clearAndSetSemantics {},
                color = CapTheme.colors.link,
                style = CapType.timeLink,
            )
        }
        Icon(
            painterResource(
                when {
                    shown == null -> CapIcons.Clock
                    iconOnly -> R.drawable.ic_cap_time_marker
                    else -> CapIcons.Close
                }
            ),
            contentDescription = null,
            tint = CapTheme.colors.link,
            modifier = Modifier.size(if (shown != null && !iconOnly) 16.dp else 22.dp),
        )
    }
}
