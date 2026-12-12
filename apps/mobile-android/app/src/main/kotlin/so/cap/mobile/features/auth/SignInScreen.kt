package so.cap.mobile.features.auth

import android.content.ActivityNotFoundException
import android.content.Context
import android.content.Intent
import androidx.activity.compose.BackHandler
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.AnimatedContentTransitionScope.SlideDirection
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.asPaddingValues
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.ime
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.relocation.BringIntoViewRequester
import androidx.compose.foundation.relocation.bringIntoViewRequester
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.input.TextFieldLineLimits
import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.LocalContentColor
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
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
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.layout.Layout
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.contentType
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.role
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
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.em
import androidx.compose.ui.unit.sp
import java.util.Locale
import so.cap.kit.VerificationCode
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapPrimaryButton
import so.cap.mobile.designsystem.CapSecondaryButton
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.LocalCapEnvironment
import so.cap.mobile.designsystem.openInAppBrowser

private const val GOOGLE = "google"
private const val START_HEIGHT = 915f
private const val START_HERO_HEIGHT = 610f
private val body16 = CapType.rowTitle.copy(fontWeight = FontWeight.Normal, lineHeight = 24.sp)

@Composable
fun SignInScreen(model: SignInModel, notice: String?, onProvider: (String) -> Unit) {
    LaunchedEffect(model) { model.loadConfig() }
    Surface(modifier = Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
        val topInset =
            WindowInsets.safeDrawing
                .only(WindowInsetsSides.Top)
                .asPaddingValues()
                .calculateTopPadding()
        BoxWithConstraints(
            Modifier.fillMaxSize()
                .windowInsetsPadding(
                    WindowInsets.safeDrawing.only(
                        WindowInsetsSides.Horizontal + WindowInsetsSides.Bottom
                    )
                )
        ) {
            AnimatedContent(
                targetState = model.step,
                modifier = Modifier.fillMaxSize(),
                transitionSpec = {
                    val direction =
                        if (targetState is SignInModel.Step.Start) SlideDirection.End
                        else SlideDirection.Start
                    slideIntoContainer(direction, CapMotion.signInStep()) +
                        fadeIn(CapMotion.signInStep()) togetherWith
                        slideOutOfContainer(direction, CapMotion.signInStep()) +
                            fadeOut(CapMotion.signInStep())
                },
                contentKey = {
                    when (it) {
                        SignInModel.Step.Start -> 0
                        SignInModel.Step.Email -> 1
                        is SignInModel.Step.Code -> 2
                    }
                },
            ) { step ->
                when (step) {
                    SignInModel.Step.Start ->
                        StartStep(model, notice, onProvider, maxHeight - topInset, topInset)
                    SignInModel.Step.Email ->
                        Box(Modifier.padding(top = topInset)) { EmailStep(model, onProvider) }
                    is SignInModel.Step.Code ->
                        Box(Modifier.padding(top = topInset)) { CodeStep(model, step.email) }
                }
            }
        }
    }
}

@Composable
private fun StartStep(
    model: SignInModel,
    notice: String?,
    onProvider: (String) -> Unit,
    viewport: Dp,
    topInset: Dp,
) {
    val scroll = rememberScrollState()
    Box {
        StartLayout(viewport, topInset, Modifier.fillMaxWidth().verticalScroll(scroll)) {
            SignInHero(topInset = topInset)
            AuthHeader(
                title = stringResource(R.string.sign_in_title),
                subtitle = stringResource(R.string.sign_in_subtitle),
            )
            Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
                val message = model.errorMessage ?: notice
                if (message != null) AuthStatusMessage(message, error = true)
                if (model.config.googleAuthAvailable) {
                    CapPrimaryButton(
                        onClick = { onProvider(GOOGLE) },
                        modifier = Modifier.fillMaxWidth(),
                        enabled = model.activity == null,
                        height = 56.dp,
                    ) {
                        if (model.activity == SignInModel.Activity.Provider(GOOGLE)) ButtonSpinner()
                        Text(stringResource(R.string.sign_in_google))
                    }
                }
                CapSecondaryButton(
                    onClick = model::showEmail,
                    modifier = Modifier.fillMaxWidth(),
                    enabled = model.activity == null,
                    height = 56.dp,
                ) {
                    Text(stringResource(R.string.sign_in_continue_email))
                }
            }
            Legal()
        }
        StatusBarScrim(scroll, topInset, viewport * (START_HERO_HEIGHT / START_HEIGHT))
    }
}

@Composable
private fun StartLayout(
    viewport: Dp,
    topInset: Dp,
    modifier: Modifier,
    content: @Composable () -> Unit,
) {
    Layout(content, modifier) { measurables, constraints ->
        val width = constraints.maxWidth
        val margin = 24.dp.roundToPx()
        val contentWidth = minOf(width - margin * 2, 364.dp.roundToPx()).coerceAtLeast(1)
        val left = (width - contentWidth) / 2
        val viewportPx = viewport.roundToPx()
        val top = topInset.roundToPx()
        val heroHeight = (viewportPx * (START_HERO_HEIGHT / START_HEIGHT)).toInt()
        val hero = measurables[0].measure(Constraints.fixed(width, heroHeight + top))
        val header = measurables[1].measure(Constraints.fixedWidth(contentWidth))
        val actions = measurables[2].measure(Constraints.fixedWidth(contentWidth))
        val legal = measurables[3].measure(Constraints.fixedWidth(contentWidth))
        val headerY = top + (viewportPx * (604f / START_HEIGHT)).toInt()
        val actionGap = 10.dp.roundToPx()
        val legalGap = 4.dp.roundToPx()
        val bottom = 32.dp.roundToPx()
        val actionsY =
            maxOf(
                top + (viewportPx * (722f / START_HEIGHT)).toInt(),
                headerY + header.height + actionGap,
            )
        val legalY = actionsY + actions.height + legalGap
        val height = maxOf(top + viewportPx, legalY + legal.height + bottom)
        layout(width, height) {
            hero.place(0, 0)
            header.place(left, headerY)
            actions.place(left, actionsY)
            legal.place(left, legalY)
        }
    }
}

@Composable
private fun EmailStep(model: SignInModel, onProvider: (String) -> Unit) {
    AuthStepScaffold(onBack = model::showSignInOptions, backEnabled = model.activity == null) {
        Spacer(Modifier.height(36.dp))
        AuthHeader(
            title = stringResource(R.string.sign_in_email_title),
            subtitle = stringResource(R.string.sign_in_email_subtitle),
        )
        Spacer(Modifier.height(26.dp))
        EmailForm(model)
        Spacer(Modifier.height(42.dp))
        Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
            val focus = LocalFocusManager.current
            CapPrimaryButton(
                onClick = {
                    focus.clearFocus()
                    model.sendCode()
                },
                modifier = Modifier.fillMaxWidth(),
                enabled = model.canSubmitEmail,
                height = 56.dp,
            ) {
                if (model.activity == SignInModel.Activity.Email) ButtonSpinner()
                Text(stringResource(R.string.sign_in_send_code))
            }
            if (model.config.googleAuthAvailable) {
                AuthTextAction(
                    text = stringResource(R.string.sign_in_use_google),
                    onClick = { onProvider(GOOGLE) },
                    enabled = model.activity == null,
                )
            }
        }
        model.errorMessage?.let {
            Spacer(Modifier.height(16.dp))
            AuthStatusMessage(it, error = true)
        }
    }
}

@Composable
private fun EmailForm(model: SignInModel) {
    val view = remember { BringIntoViewRequester() }
    var focused by remember { mutableStateOf(false) }
    val keyboard = WindowInsets.ime.getBottom(LocalDensity.current)
    LaunchedEffect(focused, keyboard) { if (focused) view.bringIntoView() }
    Column(
        modifier = Modifier.bringIntoViewRequester(view).onFocusChanged { focused = it.hasFocus }
    ) {
        Text(
            text = stringResource(R.string.sign_in_email_field_label),
            color = CapTheme.colors.textSecondary,
            style = CapType.small,
        )
        Spacer(Modifier.height(4.dp))
        EmailField(state = model.email, onSubmit = { model.sendCode() })
    }
}

@Composable
private fun EmailField(state: TextFieldState, onSubmit: () -> Unit) {
    val label = stringResource(R.string.sign_in_email_label)
    val interactions = remember { MutableInteractionSource() }
    val ink = MaterialTheme.colorScheme.onSurface
    BasicTextField(
        state = state,
        modifier =
            Modifier.fillMaxWidth().semantics {
                contentDescription = label
                contentType = ContentType.Username + ContentType.EmailAddress
            },
        textStyle =
            CapType.detailTitle.copy(
                color = ink,
                fontSize = 22.sp,
                lineHeight = 30.sp,
                letterSpacing = (-0.01f).em,
            ),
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
        cursorBrush = SolidColor(CapTheme.colors.blue),
        decorator = { field ->
            Column {
                Box(Modifier.fillMaxWidth().padding(top = 4.dp, bottom = 10.dp)) {
                    if (state.text.isEmpty()) {
                        Text(
                            text = stringResource(R.string.sign_in_email_placeholder),
                            color = CapTheme.colors.textSecondary,
                            style = CapType.detailTitle.copy(fontSize = 22.sp, lineHeight = 30.sp),
                        )
                    }
                    field()
                }
                Box(Modifier.fillMaxWidth().height(2.dp).background(ink))
            }
        },
    )
}

@Composable
private fun CodeStep(model: SignInModel, email: String) {
    val codeFocus = remember { FocusRequester() }
    LaunchedEffect(Unit) { codeFocus.requestFocus() }
    LaunchedEffect(model) {
        snapshotFlow { model.code.text.toString() }
            .collect { if (VerificationCode.isComplete(it)) model.verify() }
    }
    AuthStepScaffold(onBack = model::useDifferentEmail, backEnabled = model.activity == null) {
        Spacer(Modifier.height(36.dp))
        AuthHeader(
            title = stringResource(R.string.sign_in_code_title),
            subtitle = stringResource(R.string.sign_in_code_sent_to, email),
        )
        Spacer(Modifier.height(36.dp))
        OneTimeCodeField(
            state = model.code,
            enabled = model.activity != SignInModel.Activity.Verifying,
            wrong = model.isWrongCodeError,
            onEdited = model::noteCodeEdited,
            modifier = Modifier.focusRequester(codeFocus),
        )
        Spacer(Modifier.height(28.dp))
        Box(Modifier.fillMaxWidth().heightIn(min = 90.dp)) { CodeStatus(model) }
        Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
            CapPrimaryButton(
                onClick = { model.verify() },
                modifier = Modifier.fillMaxWidth(),
                enabled = model.canVerify,
                height = 56.dp,
            ) {
                if (model.activity == SignInModel.Activity.Verifying) ButtonSpinner()
                Text(stringResource(R.string.sign_in_continue))
            }
            if (model.isWrongCodeError || model.resendRemaining == 0) {
                CapSecondaryButton(
                    onClick = { model.resend() },
                    modifier = Modifier.fillMaxWidth(),
                    enabled = model.activity == null && model.resendRemaining == 0,
                    height = 56.dp,
                ) {
                    Text(stringResource(R.string.sign_in_send_new_code))
                }
            }
            val context = LocalContext.current
            AuthTextAction(
                text = stringResource(R.string.sign_in_open_email_app),
                onClick = { openEmailApp(context) },
            )
        }
    }
}

@Composable
private fun CodeStatus(model: SignInModel) {
    when {
        model.errorMessage != null -> AuthStatusMessage(model.errorMessage.orEmpty(), error = true)
        model.codeNotice == SignInModel.CodeNotice.Resent ->
            AuthStatusMessage(stringResource(R.string.sign_in_resent))
        model.resendRemaining > 0 -> {
            val seconds = model.resendRemaining
            val time = String.format(Locale.US, "%d:%02d", seconds / 60, seconds % 60)
            val text = stringResource(R.string.sign_in_resend_countdown, time)
            val start = text.indexOf(time)
            val annotated = buildAnnotatedString {
                append(text)
                if (start >= 0) {
                    addStyle(
                        SpanStyle(
                            color = MaterialTheme.colorScheme.onSurface,
                            fontWeight = FontWeight.SemiBold,
                            fontFeatureSettings = "tnum",
                        ),
                        start,
                        start + time.length,
                    )
                }
            }
            Text(text = annotated, color = CapTheme.colors.textSecondary, style = body16)
        }
    }
}

@Composable
private fun AuthStepScaffold(
    onBack: () -> Unit,
    backEnabled: Boolean,
    content: @Composable () -> Unit,
) {
    BackHandler(enabled = backEnabled, onBack = onBack)
    Column(Modifier.fillMaxSize()) {
        Row(
            modifier =
                Modifier.fillMaxWidth()
                    .padding(start = 12.dp, end = 12.dp, top = 14.dp)
                    .height(44.dp),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Box(
                modifier =
                    Modifier.size(44.dp)
                        .clickable(enabled = backEnabled, onClick = onBack)
                        .semantics { role = Role.Button },
                contentAlignment = Alignment.Center,
            ) {
                Icon(
                    painter = painterResource(R.drawable.ic_cap_back),
                    contentDescription = stringResource(R.string.sign_in_back),
                    tint =
                        MaterialTheme.colorScheme.onSurface.copy(
                            alpha = if (backEnabled) 1f else 0.38f
                        ),
                )
            }
            Image(
                painter = painterResource(R.drawable.ic_cap_glyph),
                contentDescription = null,
                modifier = Modifier.size(28.dp),
            )
            Spacer(Modifier.size(44.dp))
        }
        Column(
            modifier =
                Modifier.fillMaxWidth()
                    .weight(1f)
                    .verticalScroll(rememberScrollState())
                    .padding(horizontal = 24.dp),
            content = { content() },
        )
    }
}

@Composable
private fun AuthHeader(title: String, subtitle: String) {
    Column(modifier = Modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(10.dp)) {
        Text(
            text = title,
            modifier = Modifier.semantics { heading() },
            color = MaterialTheme.colorScheme.onSurface,
            style = CapType.screenTitle,
        )
        Text(text = subtitle, color = CapTheme.colors.textSecondary, style = body16)
    }
}

@Composable
private fun AuthTextAction(text: String, onClick: () -> Unit, enabled: Boolean = true) {
    Box(
        modifier =
            Modifier.fillMaxWidth()
                .height(48.dp)
                .clickable(enabled = enabled, onClick = onClick)
                .semantics { role = Role.Button },
        contentAlignment = Alignment.Center,
    ) {
        Text(
            text = text,
            color = MaterialTheme.colorScheme.onSurface.copy(alpha = if (enabled) 1f else 0.38f),
            style = CapType.body.copy(fontWeight = FontWeight.SemiBold),
            textAlign = TextAlign.Center,
        )
    }
}

@Composable
private fun AuthStatusMessage(message: String, error: Boolean = false) {
    val label = stringResource(R.string.error_text_label, message)
    val view = remember { BringIntoViewRequester() }
    val keyboard = WindowInsets.ime.getBottom(LocalDensity.current)
    LaunchedEffect(message, error, keyboard) { if (error) view.bringIntoView() }
    Text(
        text = message,
        modifier =
            Modifier.fillMaxWidth()
                .bringIntoViewRequester(view)
                .then(
                    if (error) Modifier.clearAndSetSemantics { contentDescription = label }
                    else Modifier
                ),
        color = MaterialTheme.colorScheme.onSurface,
        style = body16.copy(fontWeight = FontWeight.Medium),
    )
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
    val linkStyles =
        TextLinkStyles(
            SpanStyle(
                color = MaterialTheme.colorScheme.onSurface,
                textDecoration = TextDecoration.Underline,
            )
        )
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
        modifier = Modifier.fillMaxWidth(),
        color = CapTheme.colors.textSecondary,
        style = CapType.small,
        textAlign = TextAlign.Center,
    )
}

private fun openEmailApp(context: Context) {
    val intent = Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_APP_EMAIL)
    try {
        context.startActivity(intent)
    } catch (_: ActivityNotFoundException) {}
}
