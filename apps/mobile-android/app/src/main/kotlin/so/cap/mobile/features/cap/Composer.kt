package so.cap.mobile.features.cap

import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.scaleIn
import androidx.compose.animation.scaleOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.isImeVisible
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.input.InputTransformation
import androidx.compose.foundation.text.input.TextFieldLineLimits
import androidx.compose.foundation.text.input.placeCursorAtEnd
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.layout.layout
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.platform.LocalSoftwareKeyboardController
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import kotlin.math.roundToInt
import so.cap.kit.CapFormat
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.clearOfCursor
import so.cap.mobile.designsystem.drawCapHand
import so.cap.mobile.designsystem.monospacedDigit
import so.cap.mobile.designsystem.rememberCapHaptics

private val COMMENT_FIELD_HEIGHT = 56.dp
private val FIELD_INSET = 16.dp
internal const val LARGE_TEXT = 1.4f
internal val COMMENT_PADDING = 8.dp

/** The comment box at rest, with an empty field. */
internal fun Density.composerHeight(): Float = (COMMENT_PADDING * 2).toPx() + composerRow()

private fun Density.composerRow(): Float =
    maxOf(COMMENT_FIELD_HEIGHT.toPx(), lineOf(CapType.bodyText) + (FIELD_INSET * 2).toPx())

@Composable
internal fun ConversationComposer(
    model: CapDetailModel,
    player: CapPlayer?,
    modifier: Modifier = Modifier,
) {
    if (model.commentsEnabled) {
        val shows = model.currentSection == CapDetailModel.Section.Comments
        val focus = LocalFocusManager.current
        LaunchedEffect(shows) { if (!shows) focus.clearFocus() }
        AnimatedVisibility(
            shows,
            modifier,
            enter = expandVertically(CapMotion.smooth(), Alignment.Top) + fadeIn(CapMotion.fade()),
            exit = shrinkVertically(CapMotion.smooth(), Alignment.Top) + fadeOut(CapMotion.fade()),
        ) {
            CommentComposer(model, player)
        }
    } else if (model.reactionsEnabled) {
        Row(
            modifier.fillMaxWidth().padding(horizontal = 20.dp, vertical = COMMENT_PADDING),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(
                stringResource(R.string.comments_off),
                modifier = Modifier.weight(1f),
                color = CapTheme.colors.onCanvasSecondary,
                style = CapType.secondary,
            )
            ReactButton(model, player)
        }
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun CommentComposer(
    model: CapDetailModel,
    player: CapPlayer?,
    modifier: Modifier = Modifier,
) {
    val colors = CapTheme.colors
    val focusManager = LocalFocusManager.current
    val keyboard = LocalSoftwareKeyboardController.current
    val haptics = rememberCapHaptics()
    val focus = remember { FocusRequester() }
    var focused by remember { mutableStateOf(false) }
    var resumes by remember { mutableStateOf(false) }
    val reply = model.replyingTo
    val editing = model.editing
    val answers = reply != null || editing != null
    val largeText = LocalDensity.current.fontScale >= LARGE_TEXT
    val row = with(LocalDensity.current) { composerRow().toDp() }

    fun reconcilePin() {
        val end = player?.mediaDuration ?: return
        val pinned = model.composerTimestamp ?: return
        if (pinned > end) model.composerTimestamp = model.feedbackTimestamp(end)
    }
    fun resume() {
        if (resumes) player?.player?.play()
        resumes = false
    }
    LaunchedEffect(model) { model.keepDraft() }
    LaunchedEffect(model, player?.mediaDuration, model.composerTimestamp) { reconcilePin() }
    LaunchedEffect(model.wantsComposer) {
        if (!model.wantsComposer) return@LaunchedEffect
        focus.requestFocus()
        keyboard?.show()
        model.wantsComposer = false
    }
    val typing = WindowInsets.isImeVisible
    var typed by remember { mutableStateOf(false) }
    LaunchedEffect(typing) {
        if (typed && !typing) focusManager.clearFocus()
        typed = typing
    }
    val second by
        remember(player) {
            derivedStateOf { (player?.scrubTime ?: player?.currentTime ?: 0.0).toInt().toDouble() }
        }
    val canPin = reply == null && player != null
    val now = if (canPin) model.feedbackTimestamp(second) else null
    val live = now.takeIf { model.pinsComments && !focused && model.draft.isEmpty() }
    val pinned = if (reply == null) model.composerTimestamp ?: live else null
    val showsPin = editing == null && (pinned != null || now != null)
    // Large text leaves no room to write beside the pin, so writing moves it to a row of its own.
    val pinAbove = showsPin && largeText && (focused || model.draft.isNotEmpty())
    val pinBeside = showsPin && !pinAbove
    val pin: @Composable () -> Unit = {
        PinToggle(pinned, now ?: pinned, row) { keeps ->
            model.pinsComments = keeps
            haptics.detent()
            model.composerTimestamp =
                if (keeps) model.feedbackTimestamp(player?.currentTime ?: 0.0) else null
        }
    }
    val ring by
        animateColorAsState(
            if (focused) colors.focus else colors.onCanvas.copy(alpha = 0.06f),
            CapMotion.snappy(),
        )
    val shape = RoundedCornerShape(24.dp)
    Column(
        modifier
            .fillMaxWidth()
            .background(colors.canvas)
            .padding(
                horizontal = 12.dp,
                vertical = COMMENT_PADDING,
            ),
        verticalArrangement = Arrangement.Center,
    ) {
        Column(
            Modifier.fillMaxWidth()
                .clip(shape)
                .background(colors.panel)
                .border(if (focused) 2.dp else 1.dp, ring, shape)
        ) {
            RoomAbove(answers) { ComposerContext(model) }
            if (pinAbove) pin()
            Row(verticalAlignment = Alignment.Bottom) {
                if (pinBeside) pin()
                BasicTextField(
                    state = model.composerText,
                    modifier =
                        Modifier.weight(1f).focusRequester(focus).onFocusChanged { state ->
                            if (state.isFocused && !focused) {
                                if (canPin && model.pinsComments && model.draft.isEmpty()) {
                                    model.beginComposing(player.currentTime)
                                }
                                resumes = player?.isPlaying == true
                                player?.player?.pause()
                            } else if (!state.isFocused && focused) {
                                if (model.draft.isEmpty() && editing == null) {
                                    model.composerTimestamp = null
                                    resume()
                                }
                            }
                            focused = state.isFocused
                        },
                    textStyle = CapType.bodyText.copy(color = colors.onCanvas),
                    keyboardOptions =
                        KeyboardOptions(capitalization = KeyboardCapitalization.Sentences),
                    cursorBrush = SolidColor(colors.link),
                    inputTransformation = CommentLimit,
                    lineLimits = TextFieldLineLimits.MultiLine(maxHeightInLines = MAX_LINES),
                    decorator = { inner ->
                        Box(
                            Modifier.heightIn(min = row)
                                .padding(
                                    start = if (pinBeside) 4.dp else 18.dp,
                                    end = 8.dp,
                                    top = FIELD_INSET,
                                    bottom = FIELD_INSET,
                                ),
                            contentAlignment = Alignment.CenterStart,
                        ) {
                            if (model.composerText.text.isEmpty()) {
                                Text(
                                    composerPrompt(model),
                                    Modifier.clearOfCursor(),
                                    color = colors.onCanvasSecondary,
                                    style = CapType.bodyText,
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis,
                                )
                            }
                            inner()
                        }
                    },
                )
                val sends =
                    model.draft.isNotBlank() || focused || answers || !model.reactionsEnabled
                AnimatedContent(
                    sends,
                    modifier =
                        Modifier.padding(
                            horizontal = 4.dp,
                            vertical = (row - CapTheme.touchTarget) / 2,
                        ),
                    transitionSpec = {
                        (scaleIn(CapMotion.bouncy(), 0.6f) +
                            fadeIn(CapMotion.snappy())) togetherWith
                            (scaleOut(CapMotion.snappy(), 0.6f) + fadeOut(CapMotion.snappy()))
                    },
                    label = "composer",
                ) { showsSend ->
                    if (showsSend) {
                        SendButton(model, editing != null) {
                            haptics.confirm()
                            reconcilePin()
                            model.sendComment()
                            model.pinsComments = true
                            focusManager.clearFocus()
                            resume()
                        }
                    } else {
                        ReactButton(model, player)
                    }
                }
            }
            val left = MAX_COMMENT - model.draft.length
            if (left <= COUNTDOWN) {
                Text(
                    pluralStringResource(R.plurals.composer_left, left, left),
                    modifier = Modifier.padding(start = 18.dp, bottom = 10.dp),
                    color = colors.onCanvasSecondary,
                    style = CapType.secondary.monospacedDigit(),
                )
            }
        }
    }
}

/** Grows upwards, and says what it says only once there is room for all of it. */
@Composable
private fun RoomAbove(open: Boolean, content: @Composable () -> Unit) {
    val room = remember { Animatable(if (open) 1f else 0f) }
    LaunchedEffect(open) { room.animateTo(if (open) 1f else 0f, CapMotion.snappy()) }
    val shows by remember { derivedStateOf { room.value > 0f } }
    if (!open && !shows) return
    Box(
        Modifier.layout { measurable, constraints ->
            val placeable = measurable.measure(constraints)
            val height = (placeable.height * room.value.coerceAtLeast(0f)).roundToInt()
            layout(placeable.width, height) {
                placeable.placeWithLayer(0, 0) {
                    alpha = ((room.value - WHOLE) / (1f - WHOLE)).coerceIn(0f, 1f)
                }
            }
        }
    ) {
        content()
    }
}

@Composable
private fun composerPrompt(model: CapDetailModel): String {
    val reply = model.replyingTo ?: return stringResource(R.string.viewer_comment)
    return stringResource(R.string.composer_reply, replyName(model, reply.author.name))
}

@Composable
private fun replyName(model: CapDetailModel, name: String?): String {
    val reply = model.replyingTo
    if (reply != null && model.isMine(reply)) return stringResource(R.string.composer_yourself)
    return name?.takeIf { it.isNotBlank() } ?: stringResource(R.string.composer_reply_fallback)
}

@Composable
private fun ComposerContext(model: CapDetailModel) {
    val colors = CapTheme.colors
    val reply = remember { mutableStateOf(model.replyingTo) }
    val editing = remember { mutableStateOf(model.editing) }
    if (model.replyingTo != null || model.editing != null) {
        reply.value = model.replyingTo
        editing.value = model.editing
    }
    val edits = editing.value != null
    Row(
        Modifier.fillMaxWidth().padding(start = 18.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Column(Modifier.weight(1f).padding(top = 10.dp)) {
            Text(
                if (edits) stringResource(R.string.composer_editing)
                else
                    stringResource(
                        R.string.composer_replying_to,
                        replyName(model, reply.value?.author?.name),
                    ),
                color = colors.onCanvas,
                style = CapType.control.copy(fontSize = CapType.secondary.fontSize),
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            val quoted = (editing.value ?: reply.value)?.content.orEmpty()
            Text(
                quoted,
                color = colors.onCanvasSecondary,
                style = CapType.secondary,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
        Box(
            Modifier.size(CapTheme.touchTarget).clip(CircleShape).clickable(role = Role.Button) {
                if (edits) model.cancelEditing() else model.cancelReply()
            },
            contentAlignment = Alignment.Center,
        ) {
            Icon(
                painterResource(CapIcons.Close),
                stringResource(
                    if (edits) R.string.composer_cancel_edit else R.string.composer_cancel_reply
                ),
                tint = colors.onCanvasSecondary,
                modifier = Modifier.size(20.dp),
            )
        }
    }
}

@Composable
private fun SendButton(model: CapDetailModel, edits: Boolean, onSend: () -> Unit) {
    val colors = CapTheme.colors
    val enabled = model.draft.isNotBlank()
    val label =
        stringResource(
            when {
                edits -> R.string.composer_save_edit
                model.replyingTo != null -> R.string.composer_send_reply
                else -> R.string.composer_send
            }
        )
    val fill by
        animateColorAsState(
            if (enabled) colors.action else colors.link.copy(alpha = 0.10f),
            CapMotion.snappy(),
        )
    Box(
        Modifier.size(CapTheme.touchTarget)
            .clip(CircleShape)
            .background(fill)
            .clickable(enabled = enabled, role = Role.Button, onClick = onSend)
            .semantics { contentDescription = label },
        contentAlignment = Alignment.Center,
    ) {
        Icon(
            painterResource(if (edits) CapIcons.Check else CapIcons.ArrowUp),
            contentDescription = null,
            tint = if (enabled) colors.onAction else colors.onCanvasSecondary,
            modifier = Modifier.size(22.dp),
        )
    }
}

@Composable
private fun PinToggle(
    pinned: Double?,
    now: Double?,
    height: Dp,
    onChange: (Boolean) -> Unit,
) {
    val time = pinned ?: now ?: return
    val colors = CapTheme.colors
    val label =
        stringResource(
            if (pinned != null) R.string.composer_pinned_to else R.string.composer_pin_to,
            spokenTime(time),
        )
    val unpin = stringResource(R.string.composer_unpin)
    Row(
        Modifier.defaultMinSize(CapTheme.touchTarget, height)
            .clip(CircleShape)
            .clickable(
                role = Role.Button,
                onClickLabel = if (pinned != null) unpin else label,
            ) {
                onChange(pinned == null)
            }
            .semantics { contentDescription = label }
            .padding(start = 18.dp, end = 10.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        val hand = if (pinned != null) colors.playhead else colors.onCanvasSecondary
        Box(
            Modifier.size(width = 10.dp, height = 22.dp).drawBehind {
                drawCapHand(
                    Offset(size.width / 2, size.height),
                    size.height,
                    hand,
                    headWidth = 10.dp,
                )
            }
        )
        if (pinned != null) {
            Text(
                CapFormat.timestamp(pinned),
                modifier = Modifier.clearAndSetSemantics {},
                color = colors.onCanvas,
                style = CapType.control.monospacedDigit(),
            )
            Icon(
                painterResource(CapIcons.Close),
                contentDescription = null,
                tint = colors.onCanvasSecondary,
                modifier = Modifier.size(14.dp),
            )
        }
    }
}

private val CommentLimit = InputTransformation {
    val kept = toString().clippedToComment()
    if (kept.length < length) {
        replace(kept.length, length, "")
        placeCursorAtEnd()
    }
}

private const val MAX_LINES = 5
private const val WHOLE = 0.9f
private const val COUNTDOWN = 100
