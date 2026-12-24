package so.cap.mobile.features.auth

import android.content.ActivityNotFoundException
import android.content.ClipDescription
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.widget.Toast
import androidx.activity.compose.BackHandler
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.animate
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.MutatePriority
import androidx.compose.foundation.ScrollState
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsFocusedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.TextAutoSize
import androidx.compose.foundation.text.input.InputTransformation
import androidx.compose.foundation.text.input.TextFieldLineLimits
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.autofill.ContentType
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.lerp
import androidx.compose.ui.layout.LayoutCoordinates
import androidx.compose.ui.layout.onPlaced
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalWindowInfo
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.contentType
import androidx.compose.ui.semantics.disabled
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import kotlin.math.roundToInt
import so.cap.kit.CapFormat
import so.cap.kit.VerificationCode
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapButton
import so.cap.mobile.designsystem.CapButtonSize
import so.cap.mobile.designsystem.CapButtonStyle
import so.cap.mobile.designsystem.CapIconButton
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.clearOfCursor
import so.cap.mobile.features.auth.SignInModel.Activity
import so.cap.mobile.features.auth.SignInModel.Step

internal val CODE_GAP = 10.dp

/** A plain button's own padding, taken back so its words line up with the text above them. */
private val PLAIN_INSET = 12.dp

/**
 * The address and its code share one line: the address leaves and the line parts for six digits.
 */
@Composable
internal fun AddressScreen(model: SignInModel, onProvider: (String) -> Unit) {
    val sent = model.step as? Step.Code
    val back = {
        when {
            model.activity is Activity.Provider -> model.cancelProvider()
            sent != null -> model.useDifferentEmail()
            else -> model.showSignInOptions()
        }
    }
    BackHandler(onBack = back)
    val locked = model.activity != null && model.activity !is Activity.Provider
    val short = onShortPhone()
    val scroll = rememberScrollState()
    val status = addressStatus(model)
    val hairline = CapTheme.colors.hairline
    val page = remember { PagePlace() }
    var lines by remember { mutableStateOf(AddressLines()) }
    val air = with(LocalDensity.current) { AIR.roundToPx() }
    Box(
        Modifier.fillMaxSize().windowInsetsPadding(WindowInsets.safeDrawing),
        contentAlignment = Alignment.TopCenter,
    ) {
        Column(Modifier.widthIn(max = PAGE_WIDTH).fillMaxSize()) {
            Row(
                Modifier.fillMaxWidth().drawBehind {
                    val stroke = CapTheme.hairline.toPx()
                    drawRect(
                        hairline,
                        Offset(0f, size.height - stroke),
                        Size(size.width, stroke),
                        alpha = (scroll.value / HAIRLINE_FADE.toPx()).coerceAtMost(1f),
                    )
                },
                verticalAlignment = Alignment.CenterVertically,
            ) {
                CapIconButton(
                    CapIcons.Back,
                    stringResource(R.string.sign_in_back),
                    back,
                    Modifier.padding(4.dp).semantics { if (locked) disabled() },
                )
                if (short) {
                    Box(Modifier.padding(end = CapTheme.compactMargin)) {
                        AddressTitle(sent, CapType.heading)
                    }
                }
            }
            BoxWithConstraints(Modifier.weight(1f)) {
                val room = constraints.maxHeight
                val stuck = status?.problem == true
                val stop = lines.stop(room, stuck)
                LaunchedEffect(stop, room) { scroll.settleOn(stop) }
                Column(
                    Modifier.verticalScroll(scroll)
                        .heightIn(min = maxHeight + with(LocalDensity.current) { stop.toDp() })
                        .onPlaced { page.coordinates = it }
                        .padding(horizontal = CapTheme.compactMargin),
                    verticalArrangement = Arrangement.SpaceBetween,
                ) {
                    Column {
                        if (!short) AddressTitle(sent, CapType.opening)
                        Box(Modifier.onPlaced { lines = lines.copy(detail = page.top(it)) }) {
                            AddressDetail(model, sent)
                        }
                        Box(Modifier.onPlaced { lines = lines.copy(entry = page.top(it)) }) {
                            EntryLine(model, sent != null, if (short) 56.dp else 72.dp)
                        }
                        SignInStatusLine(
                            status,
                            Modifier.onPlaced {
                                    val top = page.top(it)
                                    lines =
                                        lines.copy(status = top, statusEnd = top + it.size.height)
                                }
                                .padding(
                                    top = if (short) 4.dp else 14.dp,
                                    bottom = if (short) 10.dp else 14.dp,
                                ),
                            lines = 0,
                        )
                    }
                    Column(
                        Modifier.onSizeChanged { lines = lines.copy(actions = it.height) }
                            .padding(bottom = AIR)
                    ) {
                        Box(
                            Modifier.onSizeChanged {
                                lines = lines.copy(action = it.height + air)
                            }
                        ) {
                            if (sent == null) EmailAction(model) else CodeAction(model)
                        }
                        SecondAction {
                            if (sent == null) BesideEmail(model, onProvider) else BesideCode(model)
                        }
                    }
                }
            }
        }
    }
}

private class PagePlace {
    var coordinates: LayoutCoordinates? = null

    fun top(line: LayoutCoordinates): Int =
        coordinates?.localPositionOf(line, Offset.Zero)?.y?.roundToInt() ?: 0
}

/** Outranks the field's own scrolling, which is content once its cursor shows. */
private suspend fun ScrollState.settleOn(target: Int) =
    scroll(MutatePriority.UserInput) {
        animate(value.toFloat(), target.toFloat(), animationSpec = CapMotion.smooth()) { at, _ ->
            scrollBy(at - value)
        }
    }

private val HAIRLINE_FADE = 12.dp

/** Kept free between the actions and the keyboard. */
private val AIR = 8.dp

/** Words that can't wrap take a smaller size than asked for before they lose their end. */
internal fun TextStyle.toFit() =
    TextAutoSize.StepBased(minFontSize = fontSize * 0.6f, maxFontSize = fontSize)

/** With the keyboard up there is no room for the title above the field, so the bar has it. */
@Composable
private fun onShortPhone(): Boolean {
    val density = LocalDensity.current
    val height = with(density) { LocalWindowInfo.current.containerSize.height.toDp() }
    return height < 560.dp + 140.dp * density.fontScale
}

@Composable
private fun AddressTitle(sent: Step.Code?, style: TextStyle) {
    AnimatedContent(
        targetState = sent != null,
        transitionSpec = { takingTurns() },
        label = "address title",
    ) { code ->
        Text(
            stringResource(if (code) R.string.sign_in_code_title else R.string.sign_in_email_title),
            Modifier.fillMaxWidth().semantics { heading() },
            style = style,
            color = CapTheme.colors.onCanvas,
            autoSize = style.toFit(),
            maxLines = 1,
        )
    }
}

@Composable
private fun AddressDetail(model: SignInModel, sent: Step.Code?) {
    AnimatedContent(
        targetState = sent,
        transitionSpec = { takingTurns() },
        label = "address detail",
    ) { shown ->
        FlowRow(
            Modifier.fillMaxWidth().heightIn(min = CapTheme.touchTarget),
            itemVerticalAlignment = Alignment.CenterVertically,
        ) {
            Text(
                if (shown == null) stringResource(R.string.sign_in_email_subtitle)
                else stringResource(R.string.sign_in_code_sent_to, shown.email),
                Modifier.padding(top = 4.dp, end = 8.dp, bottom = 4.dp),
                style = CapType.bodyText,
                color = CapTheme.colors.onCanvasSecondary,
                maxLines = 3,
                overflow = TextOverflow.Ellipsis,
            )
            if (shown != null) {
                CapButton(
                    stringResource(R.string.sign_in_change_email),
                    model::useDifferentEmail,
                    Modifier.offset(x = -PLAIN_INSET),
                    style = CapButtonStyle.Plain,
                    size = CapButtonSize.Medium,
                    enabled = model.activity == null,
                )
            }
        }
    }
}

@Composable
private fun EntryLine(model: SignInModel, code: Boolean, height: Dp) {
    val colors = CapTheme.colors
    val interactions = remember { MutableInteractionSource() }
    val focused by interactions.collectIsFocusedAsState()
    val parted by animateFloatAsState(if (code) 1f else 0f, CapMotion.smooth(), label = "parted")
    val shake = remember { Animatable(0f) }
    LaunchedEffect(model.codeSpent) {
        if (model.codeSpent && VerificationCode.isComplete(model.code.text.toString())) {
            shake.shake()
        }
    }
    LaunchedEffect(model) {
        snapshotFlow { model.code.text.toString() }
            .collect { if (VerificationCode.isComplete(it)) model.verify() }
    }
    val current = model.code.selection.end.coerceAtMost(VerificationCode.LENGTH - 1)
    val wrong = model.errorMessage != null && (!code || model.codeSpent)
    Box(Modifier.fillMaxWidth().shaken(shake)) {
        AnimatedContent(
            targetState = code,
            modifier = Modifier.fillMaxWidth(),
            transitionSpec = { takingTurns() },
            label = "address or code",
        ) { shown ->
            val focus = remember { FocusRequester() }
            if (shown) {
                OneTimeCodeField(
                    state = model.code,
                    locked = model.activity != null || model.codeSpent,
                    interactions = interactions,
                    onEdited = model::noteCodeEdited,
                    height = height,
                    modifier = Modifier.focusRequester(focus),
                )
            } else {
                EmailField(model, interactions, height, Modifier.focusRequester(focus))
            }
            LaunchedEffect(focus) { focus.requestFocus() }
        }
        Canvas(Modifier.fillMaxWidth().height(2.dp).align(Alignment.BottomCenter)) {
            val count = VerificationCode.LENGTH
            val gap = CODE_GAP.toPx() * parted
            val part = (size.width - gap * (count - 1)) / count
            val lead = if (focused) colors.focus else colors.mutedControl
            repeat(count) { index ->
                val start = index * (part + gap)
                drawLine(
                    when {
                        wrong -> colors.warning
                        index == current -> lead
                        else -> lerp(lead, colors.mutedControl, parted)
                    },
                    Offset(start, center.y),
                    Offset(start + part, center.y),
                    strokeWidth = size.height,
                    cap = if (parted > 0f) StrokeCap.Round else StrokeCap.Butt,
                )
            }
        }
    }
}

@Composable
private fun EmailField(
    model: SignInModel,
    interactions: MutableInteractionSource,
    height: Dp,
    modifier: Modifier,
) {
    val label = stringResource(R.string.sign_in_email_label)
    val colors = CapTheme.colors
    val busy = model.activity != null
    BasicTextField(
        state = model.email,
        modifier =
            modifier.fillMaxWidth().semantics {
                contentDescription = label
                contentType = ContentType.Username + ContentType.EmailAddress
                if (busy) disabled()
            },
        inputTransformation =
            remember(model) {
                InputTransformation {
                    if (model.activity != null) revertAllChanges()
                    else model.noteEmailEdited(asCharSequence().toString())
                }
            },
        textStyle = CapType.heading.copy(color = colors.onCanvas),
        keyboardOptions =
            KeyboardOptions(
                capitalization = KeyboardCapitalization.None,
                autoCorrectEnabled = false,
                keyboardType = KeyboardType.Email,
                imeAction = ImeAction.Go,
            ),
        onKeyboardAction = { model.sendCode() },
        lineLimits = TextFieldLineLimits.SingleLine,
        interactionSource = interactions,
        cursorBrush = SolidColor(colors.focus),
        decorator = { field ->
            Box(Modifier.fillMaxWidth().heightIn(min = height), Alignment.CenterStart) {
                if (model.email.text.isEmpty()) {
                    Text(
                        stringResource(R.string.sign_in_email_placeholder),
                        Modifier.clearOfCursor(),
                        color = colors.onCanvasSecondary,
                        style = CapType.heading,
                        autoSize = CapType.heading.toFit(),
                        maxLines = 1,
                    )
                }
                field()
            }
        },
    )
}

@Composable
private fun EmailAction(model: SignInModel) {
    val activity = model.activity
    when {
        activity is Activity.Provider -> BusyButton(R.string.sign_in_waiting)
        activity == Activity.Email -> BusyButton(R.string.sign_in_sending)
        activity != null -> BusyButton(R.string.sign_in_saving)
        else ->
            CapButton(
                stringResource(R.string.sign_in_send_code),
                { model.sendCode() },
                Modifier.fillMaxWidth(),
                enabled = model.canSubmitEmail,
            )
    }
}

@Composable
private fun BesideEmail(model: SignInModel, onProvider: (String) -> Unit) {
    val beside = methodBesideEmail(model.lastMethod, model.config)
    val free = model.activity == null
    when {
        model.activity is Activity.Provider ->
            PlainAction(R.string.sign_in_cancel, model::cancelProvider)
        beside == SignInModel.GOOGLE ->
            GoogleButton({ onProvider(beside) }, size = CapButtonSize.Medium, enabled = free)
        beside != null -> PlainAction(continueWith(beside), { onProvider(beside) }, free)
    }
}

@Composable
private fun CodeAction(model: SignInModel) {
    val context = LocalContext.current
    val copied = rememberCopiedSince(model.codeSentAt)
    val fillWidth = Modifier.fillMaxWidth()
    val activity = model.activity
    when {
        activity == Activity.Resending -> BusyButton(R.string.sign_in_sending)
        activity != null -> BusyButton(R.string.sign_in_checking)
        model.codeSpent ->
            CapButton(
                stringResource(R.string.sign_in_send_new_code),
                { model.resend() },
                fillWidth,
            )
        model.canVerify ->
            CapButton(stringResource(R.string.sign_in_try_again), { model.verify() }, fillWidth)
        copied != null ->
            CapButton(
                stringResource(R.string.sign_in_paste_code),
                { model.pasteCode(copied()) },
                fillWidth,
            )
        else ->
            CapButton(
                stringResource(R.string.sign_in_open_email_app),
                { openEmailApp(context) },
                fillWidth,
                style = CapButtonStyle.Quiet,
            )
    }
}

@Composable
private fun BesideCode(model: SignInModel) {
    val context = LocalContext.current
    when {
        model.activity != null -> {}
        model.codeSpent -> PlainAction(R.string.sign_in_open_email_app, { openEmailApp(context) })
        model.resendRemaining > 0 ->
            Text(
                stringResource(
                    R.string.sign_in_resend_countdown,
                    CapFormat.timestamp(model.resendRemaining.toDouble()),
                ),
                style = CapType.bodyText,
                color = CapTheme.colors.onCanvasSecondary,
                textAlign = TextAlign.Center,
            )
        else -> PlainAction(R.string.sign_in_send_new_code, { model.resend() })
    }
}

@Composable
private fun SecondAction(content: @Composable () -> Unit) {
    Box(
        Modifier.fillMaxWidth().padding(top = 6.dp).heightIn(min = CapTheme.touchTarget),
        contentAlignment = Alignment.Center,
    ) {
        content()
    }
}

@Composable
private fun PlainAction(text: Int, onClick: () -> Unit, enabled: Boolean = true) {
    CapButton(
        onClick,
        style = CapButtonStyle.Plain,
        size = CapButtonSize.Medium,
        enabled = enabled,
    ) {
        Text(stringResource(text), autoSize = CapType.control.toFit(), maxLines = 1)
    }
}

/**
 * Reads what was copied after [sentAt], or null when nothing was. Android announces every read of
 * the clipboard, so only its timestamp is looked at until the person asks to paste.
 */
@Composable
private fun rememberCopiedSince(sentAt: Long?): (() -> String)? {
    val context = LocalContext.current
    val clipboard = remember(context) { context.getSystemService(ClipboardManager::class.java) }
    val focused = LocalWindowInfo.current.isWindowFocused
    var copiedAt by remember { mutableLongStateOf(0L) }
    var used by remember { mutableStateOf<Long?>(null) }
    LaunchedEffect(focused, sentAt) {
        val description = clipboard.primaryClipDescription?.takeIf { it.holdsText() }
        if (focused) copiedAt = description?.timestamp ?: 0L
    }
    if (sentAt == null || copiedAt <= sentAt || copiedAt == used) return null
    return {
        used = copiedAt
        clipboard.primaryClip?.getItemAt(0)?.coerceToText(context)?.toString().orEmpty()
    }
}

private fun ClipDescription.holdsText() =
    hasMimeType(ClipDescription.MIMETYPE_TEXT_PLAIN) ||
        hasMimeType(ClipDescription.MIMETYPE_TEXT_HTML)

private fun openEmailApp(context: Context) {
    val intent =
        Intent(Intent.ACTION_MAIN)
            .addCategory(Intent.CATEGORY_APP_EMAIL)
            .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
    try {
        context.startActivity(intent)
    } catch (_: ActivityNotFoundException) {
        Toast.makeText(context, R.string.sign_in_email_app_unavailable, Toast.LENGTH_LONG).show()
    }
}
