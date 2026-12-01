package so.cap.mobile.features.cap

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.FilledIconButton
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextField
import androidx.compose.material3.TextFieldDefaults
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import so.cap.kit.CapFormat
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.monospacedDigit

@Composable
internal fun CommentComposer(
    model: CapDetailModel,
    player: CapPlayer?,
    ownerName: String?,
    modifier: Modifier = Modifier,
) {
    val focusManager = LocalFocusManager.current
    val focus = remember { FocusRequester() }
    var focused by remember { mutableStateOf(false) }
    val canSend = model.draft.isNotBlank() && !model.isSendingComment
    val reply = model.replyingTo
    val fallback = stringResource(R.string.composer_reply_fallback)
    val placeholder =
        when {
            reply != null ->
                stringResource(R.string.composer_reply, reply.author.name.firstWord() ?: fallback)
            else ->
                ownerName.firstWord()?.let { stringResource(R.string.composer_respond, it) }
                    ?: stringResource(R.string.composer_add)
        }
    val pins = reply == null && !model.isScreenshot
    LaunchedEffect(reply?.id) { if (reply != null) focus.requestFocus() }
    Column(
        modifier
            .fillMaxWidth()
            .padding(horizontal = CapTheme.spacing)
            .padding(top = 6.dp, bottom = 8.dp),
        verticalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        AnimatedVisibility(reply != null) {
            Row(
                Modifier.fillMaxWidth().padding(horizontal = 20.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(6.dp),
            ) {
                val secondary = MaterialTheme.colorScheme.onSurfaceVariant
                Icon(
                    painterResource(R.drawable.ic_reply),
                    contentDescription = null,
                    tint = secondary,
                    modifier = Modifier.size(14.dp),
                )
                Text(
                    stringResource(R.string.composer_replying_to, reply?.author?.name ?: fallback),
                    modifier = Modifier.weight(1f),
                    color = secondary,
                    style = CapType.footnote.copy(fontWeight = FontWeight.Medium),
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
                IconButton(onClick = model::cancelReply, modifier = Modifier.size(32.dp)) {
                    Icon(
                        painterResource(R.drawable.ic_cancel),
                        contentDescription = stringResource(R.string.composer_cancel_reply),
                        tint = secondary,
                        modifier = Modifier.size(18.dp),
                    )
                }
            }
        }
        Row(
            verticalAlignment = Alignment.Bottom,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            TextField(
                value = model.draft,
                onValueChange = { model.draft = it.clippedToComment() },
                modifier =
                    Modifier.weight(1f).focusRequester(focus).onFocusChanged { state ->
                        if (state.isFocused && !focused) {
                            model.beginComposing(player?.currentTime ?: 0.0)
                            player?.player?.pause()
                        }
                        focused = state.isFocused
                    },
                placeholder = { Text(placeholder) },
                leadingIcon =
                    if (pins) {
                        { TimestampToggle(model, player, focused) }
                    } else {
                        null
                    },
                shape = RoundedCornerShape(22.dp),
                colors =
                    TextFieldDefaults.colors(
                        focusedContainerColor = MaterialTheme.colorScheme.surfaceContainerHigh,
                        unfocusedContainerColor = MaterialTheme.colorScheme.surfaceContainerHigh,
                        focusedIndicatorColor = Color.Transparent,
                        unfocusedIndicatorColor = Color.Transparent,
                        disabledIndicatorColor = Color.Transparent,
                    ),
                minLines = 1,
                maxLines = 5,
            )
            FilledIconButton(
                onClick = {
                    focusManager.clearFocus()
                    model.sendComment()
                },
                enabled = canSend,
                modifier = Modifier.padding(bottom = 6.dp).size(44.dp),
            ) {
                if (model.isSendingComment) {
                    CircularProgressIndicator(
                        modifier = Modifier.size(20.dp).clearAndSetSemantics {},
                        strokeWidth = 2.dp,
                    )
                } else {
                    Icon(
                        painterResource(R.drawable.ic_arrow_upward),
                        contentDescription =
                            stringResource(
                                if (reply == null) R.string.composer_send
                                else R.string.composer_send_reply
                            ),
                    )
                }
            }
        }
    }
}

private fun String?.firstWord(): String? = this?.split(' ')?.firstOrNull { it.isNotEmpty() }

@Composable
private fun TimestampToggle(model: CapDetailModel, player: CapPlayer?, focused: Boolean) {
    var open by remember { mutableStateOf(false) }
    val accent = MaterialTheme.colorScheme.primary
    val feedback = model.feedbackTimestamp(player?.currentTime ?: 0.0)
    val pinned = model.composerTimestamp
    val shown = pinned ?: if (focused) null else feedback
    val label =
        pinned?.let { stringResource(R.string.composer_pinned_to, CapFormat.timestamp(it)) }
            ?: stringResource(R.string.composer_not_pinned)
    Box(Modifier.padding(start = 8.dp)) {
        Box(
            Modifier.defaultMinSize(minWidth = 28.dp, minHeight = 28.dp)
                .clip(CircleShape)
                .then(
                    if (shown != null) Modifier.background(accent.copy(alpha = 0.14f)) else Modifier
                )
                .clickable(
                    onClickLabel = stringResource(R.string.composer_pin_hint),
                    role = Role.Button,
                ) {
                    open = true
                }
                .clearAndSetSemantics {
                    contentDescription = label
                    role = Role.Button
                },
            contentAlignment = Alignment.Center,
        ) {
            if (shown != null) {
                Text(
                    CapFormat.timestamp(shown),
                    modifier = Modifier.padding(horizontal = 8.dp),
                    color = accent,
                    style =
                        CapType.caption.copy(fontWeight = FontWeight.SemiBold).monospacedDigit(),
                )
            } else {
                Icon(
                    painterResource(R.drawable.ic_schedule),
                    contentDescription = null,
                    tint = MaterialTheme.colorScheme.onSurfaceVariant,
                    modifier = Modifier.size(18.dp),
                )
            }
        }
        DropdownMenu(expanded = open, onDismissRequest = { open = false }) {
            if (feedback != null) {
                DropdownMenuItem(
                    text = {
                        Text(
                            stringResource(R.string.composer_pin_to, CapFormat.timestamp(feedback))
                        )
                    },
                    leadingIcon = { Icon(painterResource(R.drawable.ic_schedule), null) },
                    onClick = {
                        model.composerTimestamp = feedback
                        open = false
                    },
                )
            }
            if (pinned != null) {
                DropdownMenuItem(
                    text = { Text(stringResource(R.string.composer_unpin)) },
                    leadingIcon = { Icon(painterResource(R.drawable.ic_close), null) },
                    onClick = {
                        model.composerTimestamp = null
                        open = false
                    },
                )
            }
        }
    }
}
