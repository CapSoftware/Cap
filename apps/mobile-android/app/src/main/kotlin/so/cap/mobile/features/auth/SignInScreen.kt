package so.cap.mobile.features.auth

import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.AnimatedContentTransitionScope.SlideDirection
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsFocusedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.ime
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.relocation.BringIntoViewRequester
import androidx.compose.foundation.relocation.bringIntoViewRequester
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.input.TextFieldLineLimits
import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.LocalContentColor
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.autofill.ContentType
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.layout.Layout
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.contentType
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.LinkAnnotation
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.TextLinkStyles
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import so.cap.kit.VerificationCode
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.ErrorText
import so.cap.mobile.designsystem.InkButton
import so.cap.mobile.designsystem.LocalCapEnvironment
import so.cap.mobile.designsystem.ProviderButton
import so.cap.mobile.designsystem.monospacedDigit
import so.cap.mobile.designsystem.openInAppBrowser

private val heroMinimum = 96.dp
private val heroMaximum = 300.dp
private val columnMaximum = 520.dp
private val legalGap = 16.dp
private val legalBottom = 8.dp
private const val APPLE = "apple"
private const val GOOGLE = "google"
private val linkLabel = CapType.subheadline.copy(fontWeight = FontWeight.SemiBold)

@Composable
fun SignInScreen(model: SignInModel, notice: String?, onProvider: (String) -> Unit) {
    LaunchedEffect(model) { model.loadConfig() }
    Surface(modifier = Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
        BoxWithConstraints(Modifier.fillMaxSize().windowInsetsPadding(WindowInsets.safeDrawing)) {
            SignInColumn(
                viewport = maxHeight,
                modifier = Modifier.fillMaxWidth().verticalScroll(rememberScrollState()),
            ) {
                SignInHero()
                Column(
                    modifier = Modifier.padding(horizontal = 24.dp),
                    verticalArrangement = Arrangement.spacedBy(28.dp),
                ) {
                    Header(model.step)
                    AnimatedContent(
                        targetState = model.step,
                        transitionSpec = {
                            val direction =
                                if (targetState is SignInModel.Step.Code) SlideDirection.Start
                                else SlideDirection.End
                            slideIntoContainer(direction, CapMotion.signInStep()) +
                                fadeIn(CapMotion.signInStep()) togetherWith
                                slideOutOfContainer(direction, CapMotion.signInStep()) +
                                    fadeOut(CapMotion.signInStep())
                        },
                        contentKey = { it is SignInModel.Step.Code },
                    ) { step ->
                        when (step) {
                            SignInModel.Step.Start -> StartPanel(model, notice, onProvider)
                            is SignInModel.Step.Code -> CodePanel(model, step.email)
                        }
                    }
                }
                Legal()
            }
        }
    }
}

@Composable
private fun SignInColumn(viewport: Dp, modifier: Modifier, content: @Composable () -> Unit) {
    Layout(content, modifier) { measurables, constraints ->
        val width = minOf(constraints.maxWidth, columnMaximum.roundToPx())
        val form = measurables[1].measure(Constraints.fixedWidth(width))
        val legal = measurables[2].measure(Constraints.fixedWidth(width))
        val bottom = legalBottom.roundToPx()
        val free = viewport.roundToPx() - form.height - legal.height - bottom
        val heroHeight = (free / 2).coerceIn(heroMinimum.roundToPx(), heroMaximum.roundToPx())
        val hero = measurables[0].measure(Constraints.fixed(width, heroHeight))
        val gap = maxOf(legalGap.roundToPx(), free - heroHeight)
        val left = (constraints.maxWidth - width) / 2
        layout(constraints.maxWidth, heroHeight + form.height + gap + legal.height + bottom) {
            hero.place(left, 0)
            form.place(left, heroHeight)
            legal.place(left, heroHeight + form.height + gap)
        }
    }
}

@Composable
private fun Header(step: SignInModel.Step) {
    val start = step == SignInModel.Step.Start
    Column(
        modifier = Modifier.fillMaxWidth().semantics(mergeDescendants = true) { heading() },
        verticalArrangement = Arrangement.spacedBy(8.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        Text(
            text =
                stringResource(if (start) R.string.sign_in_title else R.string.sign_in_code_title),
            style = CapType.largeTitle.copy(fontWeight = FontWeight.Bold),
            textAlign = TextAlign.Center,
        )
        Text(
            text =
                stringResource(
                    if (start) R.string.sign_in_subtitle else R.string.sign_in_code_subtitle
                ),
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            style = CapType.body,
            textAlign = TextAlign.Center,
        )
    }
}

@Composable
private fun StartPanel(model: SignInModel, notice: String?, onProvider: (String) -> Unit) {
    Column(verticalArrangement = Arrangement.spacedBy(14.dp)) {
        if (notice != null && model.errorMessage == null) ErrorText(notice)
        EmailForm(model)
        model.errorMessage?.let { RevealedError(it) }
        if (model.config.appleAuthAvailable || model.config.googleAuthAvailable) {
            Row(
                modifier = Modifier.padding(vertical = 2.dp).clearAndSetSemantics {},
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                HorizontalDivider(Modifier.weight(1f))
                Text(
                    text = stringResource(R.string.sign_in_or),
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    style = CapType.footnote,
                )
                HorizontalDivider(Modifier.weight(1f))
            }
        }
        if (model.config.appleAuthAvailable) {
            ProviderButton(
                title = stringResource(R.string.sign_in_apple),
                isLoading = model.activity == SignInModel.Activity.Provider(APPLE),
                onClick = { onProvider(APPLE) },
                enabled = model.activity == null,
            ) {
                Icon(
                    painter = painterResource(R.drawable.ic_apple),
                    contentDescription = null,
                    modifier = Modifier.size(20.dp),
                )
            }
        }
        if (model.config.googleAuthAvailable) {
            ProviderButton(
                title = stringResource(R.string.sign_in_google),
                isLoading = model.activity == SignInModel.Activity.Provider(GOOGLE),
                onClick = { onProvider(GOOGLE) },
                enabled = model.activity == null,
            ) {
                Image(
                    painter = painterResource(R.drawable.ic_google),
                    contentDescription = null,
                    modifier = Modifier.size(18.dp),
                )
            }
        }
    }
}

@Composable
private fun EmailForm(model: SignInModel) {
    val focus = LocalFocusManager.current
    val view = remember { BringIntoViewRequester() }
    var focused by remember { mutableStateOf(false) }
    val keyboard = WindowInsets.ime.getBottom(LocalDensity.current)
    LaunchedEffect(focused, keyboard) { if (focused) view.bringIntoView() }
    Column(
        modifier = Modifier.bringIntoViewRequester(view).onFocusChanged { focused = it.hasFocus },
        verticalArrangement = Arrangement.spacedBy(14.dp),
    ) {
        EmailField(state = model.email, onSubmit = { model.sendCode() })
        InkButton(
            onClick = {
                focus.clearFocus()
                model.sendCode()
            },
            enabled = model.canSubmitEmail,
        ) {
            if (model.activity == SignInModel.Activity.Email) {
                ButtonSpinner()
            } else {
                Icon(
                    painter = painterResource(R.drawable.ic_mail),
                    contentDescription = null,
                    modifier = Modifier.size(20.dp),
                )
            }
            Text(stringResource(R.string.sign_in_continue_email))
        }
    }
}

@Composable
private fun RevealedError(message: String) {
    val view = remember { BringIntoViewRequester() }
    val keyboard = WindowInsets.ime.getBottom(LocalDensity.current)
    LaunchedEffect(message, keyboard) { view.bringIntoView() }
    ErrorText(message, Modifier.bringIntoViewRequester(view))
}

@Composable
private fun EmailField(state: TextFieldState, onSubmit: () -> Unit) {
    val label = stringResource(R.string.sign_in_email_label)
    val interactions = remember { MutableInteractionSource() }
    val focused by interactions.collectIsFocusedAsState()
    val ink = MaterialTheme.colorScheme.onSurface
    val ring by
        animateColorAsState(
            targetValue = if (focused) ink.copy(alpha = 0.25f) else Color.Transparent,
            animationSpec = CapMotion.focus(),
        )
    BasicTextField(
        state = state,
        modifier =
            Modifier.fillMaxWidth().semantics {
                contentDescription = label
                contentType = ContentType.Username + ContentType.EmailAddress
            },
        textStyle = CapType.body.copy(color = ink),
        keyboardOptions =
            KeyboardOptions(
                capitalization = KeyboardCapitalization.None,
                autoCorrectEnabled = false,
                keyboardType = KeyboardType.Email,
                imeAction = ImeAction.Go,
            ),
        onKeyboardAction = { onSubmit() },
        lineLimits = TextFieldLineLimits.SingleLine,
        interactionSource = interactions,
        cursorBrush = SolidColor(MaterialTheme.colorScheme.primary),
        decorator = { field ->
            Box(
                modifier =
                    Modifier.defaultMinSize(minHeight = 52.dp)
                        .background(MaterialTheme.colorScheme.surfaceVariant, CircleShape)
                        .border(1.dp, ring, CircleShape)
                        .padding(horizontal = 18.dp),
                contentAlignment = Alignment.CenterStart,
            ) {
                if (state.text.isEmpty()) {
                    Text(
                        text = stringResource(R.string.sign_in_email_placeholder),
                        color = MaterialTheme.colorScheme.outline,
                        style = CapType.body,
                    )
                }
                field()
            }
        },
    )
}

@Composable
private fun CodePanel(model: SignInModel, email: String) {
    val codeFocus = remember { FocusRequester() }
    LaunchedEffect(Unit) { codeFocus.requestFocus() }
    LaunchedEffect(model) {
        snapshotFlow { model.code.text.toString() }
            .collect { if (VerificationCode.isComplete(it)) model.verify() }
    }
    Column(verticalArrangement = Arrangement.spacedBy(16.dp)) {
        val sentTo = stringResource(R.string.sign_in_code_sent_to, email)
        Text(
            text =
                buildAnnotatedString {
                    append(sentTo)
                    val start = sentTo.indexOf(email)
                    if (start >= 0) {
                        addStyle(
                            SpanStyle(fontWeight = FontWeight.Bold),
                            start,
                            start + email.length,
                        )
                    }
                },
            modifier = Modifier.fillMaxWidth(),
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            style = CapType.subheadline,
            textAlign = TextAlign.Center,
        )
        OneTimeCodeField(
            state = model.code,
            enabled = model.activity != SignInModel.Activity.Verifying,
            modifier = Modifier.focusRequester(codeFocus),
        )
        model.errorMessage?.let { RevealedError(it) }
        InkButton(onClick = { model.verify() }, enabled = model.canVerify) {
            if (model.activity == SignInModel.Activity.Verifying) ButtonSpinner()
            Text(stringResource(R.string.sign_in_verify))
        }
        FlowRow(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.SpaceBetween,
            itemVerticalAlignment = Alignment.CenterVertically,
        ) {
            val idle = model.activity == null
            TextButton(onClick = model::useDifferentEmail, enabled = idle) {
                Text(stringResource(R.string.sign_in_different_email), style = linkLabel)
            }
            TextButton(onClick = { model.resend() }, enabled = idle && model.resendRemaining == 0) {
                when {
                    model.activity == SignInModel.Activity.Resending -> ButtonSpinner()
                    model.resendRemaining > 0 ->
                        Text(
                            text =
                                stringResource(R.string.sign_in_resend_in, model.resendRemaining),
                            style = linkLabel.monospacedDigit(),
                        )
                    else -> Text(stringResource(R.string.sign_in_resend), style = linkLabel)
                }
            }
        }
    }
}

@Composable
private fun ButtonSpinner() {
    CircularProgressIndicator(
        modifier = Modifier.size(20.dp).clearAndSetSemantics {},
        color = LocalContentColor.current,
        strokeWidth = 2.dp,
    )
}

@Composable
private fun Legal() {
    val context = LocalContext.current
    val environment = LocalCapEnvironment.current
    val terms = stringResource(R.string.sign_in_terms)
    val privacy = stringResource(R.string.sign_in_privacy)
    val text = stringResource(R.string.sign_in_legal, terms, privacy)
    val linkStyles = TextLinkStyles(SpanStyle(color = MaterialTheme.colorScheme.onSurface))
    val links = listOf(terms to environment.termsUrl, privacy to environment.privacyUrl)
    val annotated = buildAnnotatedString {
        append(text)
        for ((label, url) in links) {
            val start = text.indexOf(label)
            if (start < 0) continue
            addLink(
                LinkAnnotation.Url(url, linkStyles) { openInAppBrowser(context, url) },
                start,
                start + label.length,
            )
        }
    }
    Text(
        text = annotated,
        modifier = Modifier.fillMaxWidth().padding(horizontal = 40.dp),
        color = MaterialTheme.colorScheme.onSurfaceVariant,
        style = CapType.footnote,
        textAlign = TextAlign.Center,
    )
}
