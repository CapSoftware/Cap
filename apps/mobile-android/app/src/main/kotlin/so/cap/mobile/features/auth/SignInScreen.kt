package so.cap.mobile.features.auth

import android.content.ActivityNotFoundException
import android.content.Context
import android.content.Intent
import android.widget.Toast
import androidx.activity.compose.BackHandler
import androidx.annotation.DrawableRes
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.AnimatedContentTransitionScope.SlideDirection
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
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.ime
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.relocation.BringIntoViewRequester
import androidx.compose.foundation.relocation.bringIntoViewRequester
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.input.InputTransformation
import androidx.compose.foundation.text.input.TextFieldLineLimits
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.autofill.ContentType
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.contentType
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import so.cap.kit.CapFormat
import so.cap.kit.VerificationCode
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapIconButton
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapPrimaryButton
import so.cap.mobile.designsystem.CapTextAction
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapTopBar
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.LocalCapEnvironment
import so.cap.mobile.designsystem.openInAppBrowser
import so.cap.mobile.features.auth.SignInModel.Activity
import so.cap.mobile.features.auth.SignInModel.Step

private const val GOOGLE = "google"

@Composable
fun SignInScreen(model: SignInModel, notice: String?, onProvider: (String) -> Unit) {
    LaunchedEffect(model) { model.loadConfig() }
    Surface(modifier = Modifier.fillMaxSize(), color = CapTheme.colors.canvas) {
        if (
            model.activity is Activity.Provider ||
                (model.activity == Activity.Verifying && model.step !is Step.Code)
        ) {
            BrowserStep(model)
            return@Surface
        }
        AnimatedContent(
            targetState = model.step,
            transitionSpec = {
                val direction =
                    if (targetState == Step.Start || initialState is Step.Code) SlideDirection.End
                    else SlideDirection.Start
                slideIntoContainer(direction, CapMotion.signInStep()) +
                    fadeIn(CapMotion.signInStep()) togetherWith
                    slideOutOfContainer(direction, CapMotion.signInStep()) +
                        fadeOut(CapMotion.signInStep())
            },
        ) { step ->
            when (step) {
                Step.Start -> StartStep(model, notice, onProvider)
                Step.Email -> EmailStep(model, onProvider)
                is Step.Code -> CodeStep(model, step.email)
            }
        }
    }
}

@Composable
internal fun EntryPage(body: @Composable () -> Unit, actions: @Composable () -> Unit) {
    BoxWithConstraints(
        Modifier.fillMaxSize().windowInsetsPadding(WindowInsets.safeDrawing),
        contentAlignment = Alignment.TopCenter,
    ) {
        Column(
            Modifier.widthIn(max = 512.dp)
                .fillMaxWidth()
                .verticalScroll(rememberScrollState())
                .heightIn(min = maxHeight)
                .padding(horizontal = CapTheme.compactMargin),
            verticalArrangement = Arrangement.SpaceBetween,
        ) {
            Column(Modifier.fillMaxWidth()) {
                Box(Modifier.height(84.dp), contentAlignment = Alignment.CenterStart) {
                    Image(
                        painterResource(CapTheme.lockup),
                        stringResource(R.string.app_name),
                        Modifier.size(106.dp, 40.dp),
                    )
                }
                body()
                Spacer(Modifier.height(24.dp))
            }
            Column(
                Modifier.fillMaxWidth().padding(bottom = 8.dp),
                verticalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                actions()
            }
        }
    }
}

@Composable
private fun StartStep(model: SignInModel, notice: String?, onProvider: (String) -> Unit) {
    val failure = model.errorMessage
    val google = model.config.googleAuthAvailable
    EntryPage(
        body = {
            if (failure != null || notice != null) {
                StatusHeader(
                    icon = if (failure != null) R.drawable.ic_error else R.drawable.ic_lock,
                    title =
                        stringResource(
                            if (failure != null) R.string.sign_in_failed else R.string.sign_in_again
                        ),
                    message = failure ?: notice.orEmpty(),
                    error = true,
                )
            } else {
                EntryHeading(
                    stringResource(R.string.sign_in_title),
                    stringResource(R.string.sign_in_subtitle),
                    style = CapType.opening.copy(fontSize = 38.sp, lineHeight = 43.sp),
                )
                Spacer(Modifier.height(26.dp))
                SignInHero()
            }
        },
        actions = {
            if (model.providerCancelled) {
                AuthStatusMessage(stringResource(R.string.sign_in_cancelled), error = true)
            }
            if (google) {
                CapPrimaryButton(
                    text =
                        stringResource(
                            if (failure == null) R.string.sign_in_google
                            else R.string.sign_in_try_again
                        ),
                    onClick = { onProvider(GOOGLE) },
                    modifier = Modifier.fillMaxWidth(),
                )
            }
            EmailAction(
                text = stringResource(R.string.sign_in_continue_email),
                onClick = model::showEmail,
                primary = !google,
            )
            Legal()
        },
    )
}

@Composable
private fun BrowserStep(model: SignInModel) {
    val waiting = model.activity is Activity.Provider
    BackHandler { if (waiting) model.cancelProvider() }
    EntryPage(
        body = {
            StatusHeader(
                icon = R.drawable.ic_entry_external,
                title = stringResource(R.string.sign_in_finish),
                message =
                    stringResource(
                        if (waiting) R.string.sign_in_browser_hint else R.string.sign_in_saving
                    ),
            )
            Row(
                Modifier.fillMaxWidth().padding(top = 24.dp),
                horizontalArrangement = Arrangement.spacedBy(10.dp, Alignment.CenterHorizontally),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                CircularProgressIndicator(
                    Modifier.size(18.dp),
                    color = CapTheme.colors.link,
                    strokeWidth = 2.dp,
                )
                if (waiting) {
                    Text(
                        stringResource(R.string.sign_in_waiting),
                        style = CapType.secondary,
                        color = CapTheme.colors.onCanvasSecondary,
                    )
                }
            }
        },
        actions = {
            if (waiting) {
                CapTextAction(
                    stringResource(R.string.sign_in_cancel),
                    model::cancelProvider,
                    Modifier.fillMaxWidth(),
                )
            }
            Legal()
        },
    )
}

@Composable
private fun StatusHeader(
    @DrawableRes icon: Int,
    title: String,
    message: String,
    error: Boolean = false,
) {
    val colors = CapTheme.colors
    val label = stringResource(R.string.error_text_label, message)
    Column(
        Modifier.fillMaxWidth().padding(top = 64.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        Box(
            Modifier.size(66.dp).background(colors.panel, RoundedCornerShape(20.dp)),
            contentAlignment = Alignment.Center,
        ) {
            Icon(painterResource(icon), null, Modifier.size(28.dp), tint = colors.link)
        }
        Spacer(Modifier.height(24.dp))
        Text(
            title,
            Modifier.semantics { heading() },
            style = CapType.section,
            textAlign = TextAlign.Center,
        )
        Spacer(Modifier.height(10.dp))
        Text(
            message,
            modifier =
                if (error) Modifier.clearAndSetSemantics { contentDescription = label }
                else Modifier,
            color = colors.onCanvasSecondary,
            style = CapType.reading,
            textAlign = TextAlign.Center,
        )
    }
}

@Composable
private fun EmailStep(model: SignInModel, onProvider: (String) -> Unit) {
    val busy = model.activity != null
    val focus = LocalFocusManager.current
    val submit: () -> Unit = {
        if (model.canSubmitEmail) focus.clearFocus()
        model.sendCode()
    }
    AuthStepScaffold(model::showSignInOptions, !busy) {
        EntryHeading(
            stringResource(R.string.sign_in_email_title),
            stringResource(R.string.sign_in_email_subtitle),
        )
        Spacer(Modifier.height(26.dp))
        Text(stringResource(R.string.sign_in_email_label), style = CapType.secondary)
        Spacer(Modifier.height(15.dp))
        EmailField(model, submit)
        val error = model.errorMessage
        if (error != null || model.providerCancelled) {
            Spacer(Modifier.height(14.dp))
            AuthStatusMessage(error ?: stringResource(R.string.sign_in_cancelled), error = true)
        }
        Spacer(Modifier.height(28.dp))
        CapPrimaryButton(
            text =
                stringResource(
                    when {
                        busy -> R.string.sign_in_sending
                        error != null && model.canSubmitEmail -> R.string.sign_in_try_again
                        else -> R.string.sign_in_send_code
                    }
                ),
            onClick = submit,
            modifier = Modifier.fillMaxWidth(),
            enabled = model.canSubmitEmail,
        )
        if (model.config.googleAuthAvailable) {
            TextButton(
                onClick = { onProvider(GOOGLE) },
                modifier = Modifier.fillMaxWidth().heightIn(min = CapTheme.touchTarget),
                enabled = !busy,
            ) {
                Text(
                    stringResource(R.string.sign_in_use_google),
                    style = CapType.control,
                    color = CapTheme.colors.link,
                )
            }
        }
    }
}

@Composable
private fun EmailField(model: SignInModel, onSubmit: () -> Unit) {
    val label = stringResource(R.string.sign_in_email_label)
    val interactions = remember { MutableInteractionSource() }
    val focused by interactions.collectIsFocusedAsState()
    val colors = CapTheme.colors
    val border =
        when {
            model.errorMessage != null -> MaterialTheme.colorScheme.error
            focused -> colors.focus
            else -> colors.hairline
        }
    val shape = RoundedCornerShape(13.dp)
    BasicTextField(
        state = model.email,
        enabled = model.activity == null,
        modifier =
            Modifier.fillMaxWidth()
                .background(colors.panel, shape)
                .border(if (focused) 2.dp else 1.dp, border, shape)
                .semantics {
                    contentDescription = label
                    contentType = ContentType.Username + ContentType.EmailAddress
                },
        inputTransformation =
            remember(model) {
                InputTransformation { model.noteEmailEdited(asCharSequence().toString()) }
            },
        textStyle = CapType.reading.copy(color = colors.onCanvas),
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
        cursorBrush = SolidColor(colors.link),
        decorator = { field ->
            Box(
                Modifier.fillMaxWidth().heightIn(min = 58.dp).padding(14.dp),
                contentAlignment = Alignment.CenterStart,
            ) {
                if (model.email.text.isEmpty()) {
                    Text(
                        stringResource(R.string.sign_in_email_placeholder),
                        color = colors.onCanvasSecondary,
                        style = CapType.reading,
                    )
                }
                field()
            }
        },
    )
}

@Composable
private fun CodeStep(model: SignInModel, email: String) {
    val codeFocus = remember { FocusRequester() }
    val codeArea = remember { BringIntoViewRequester() }
    val keyboard = WindowInsets.ime.getBottom(LocalDensity.current)
    val busy = model.activity != null
    val error = model.errorMessage
    LaunchedEffect(model) {
        snapshotFlow { model.code.text.toString() }
            .collect { if (VerificationCode.isComplete(it)) model.verify() }
    }
    LaunchedEffect(busy) {
        if (!busy && model.code.text.isEmpty()) codeFocus.requestFocus()
    }
    LaunchedEffect(keyboard, busy, error) {
        if (keyboard > 0 && !busy && error == null) codeArea.bringIntoView()
    }
    AuthStepScaffold(model::useDifferentEmail, !busy) {
        EntryHeading(
            stringResource(R.string.sign_in_code_title),
            stringResource(R.string.sign_in_code_sent_to, email),
        )
        Spacer(Modifier.height(30.dp))
        OneTimeCodeField(
            state = model.code,
            enabled = !busy,
            wrong = error != null,
            onEdited = model::noteCodeEdited,
            modifier =
                Modifier.bringIntoViewRequester(codeArea)
                    .padding(bottom = 24.dp)
                    .focusRequester(codeFocus),
        )
        Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
            when {
                model.activity == Activity.Verifying ->
                    AuthStatusMessage(stringResource(R.string.sign_in_checking), checking = true)
                error != null ->
                    AuthStatusMessage(
                        if (model.codeSpent) stringResource(R.string.sign_in_code_unusable)
                        else error,
                        error = true,
                    )
                model.codeNotice == SignInModel.CodeNotice.Resent ->
                    AuthStatusMessage(stringResource(R.string.sign_in_resent))
            }
            if (model.resendRemaining > 0) {
                Text(
                    stringResource(
                        R.string.sign_in_resend_countdown,
                        CapFormat.timestamp(model.resendRemaining.toDouble()),
                    ),
                    color = CapTheme.colors.onCanvasSecondary,
                    style = CapType.bodyText,
                )
            } else if (model.activity != Activity.Verifying) {
                CapPrimaryButton(
                    text =
                        stringResource(
                            if (busy) R.string.sign_in_sending else R.string.sign_in_send_new_code
                        ),
                    onClick = { model.resend() },
                    modifier = Modifier.fillMaxWidth(),
                    enabled = !busy,
                )
            }
            val context = LocalContext.current
            EmailAction(
                stringResource(R.string.sign_in_open_email_app),
                { openEmailApp(context) },
                enabled = !busy,
            )
            TextButton(
                onClick = model::useDifferentEmail,
                modifier = Modifier.fillMaxWidth().heightIn(min = CapTheme.touchTarget),
                enabled = !busy,
            ) {
                Text(
                    stringResource(R.string.sign_in_change_email),
                    style = CapType.control,
                    color = CapTheme.colors.link,
                )
            }
        }
    }
}

@Composable
private fun AuthStepScaffold(
    onBack: () -> Unit,
    backEnabled: Boolean,
    content: @Composable () -> Unit,
) {
    BackHandler { if (backEnabled) onBack() }
    Box(
        Modifier.fillMaxSize().windowInsetsPadding(WindowInsets.safeDrawing),
        contentAlignment = Alignment.TopCenter,
    ) {
        Column(Modifier.widthIn(max = 512.dp).fillMaxWidth()) {
            CapTopBar(
                navigation = {
                    CapIconButton(
                        R.drawable.ic_cap_back,
                        stringResource(R.string.sign_in_back),
                        onBack,
                        enabled = backEnabled,
                    )
                },
                actions = {
                    Box(Modifier.size(CapTheme.touchTarget), contentAlignment = Alignment.Center) {
                        Image(painterResource(R.drawable.ic_cap_glyph), null, Modifier.size(30.dp))
                    }
                },
            )
            Column(
                Modifier.fillMaxWidth()
                    .weight(1f)
                    .verticalScroll(rememberScrollState())
                    .padding(horizontal = CapTheme.compactMargin)
                    .padding(top = 6.dp, bottom = 20.dp)
            ) {
                content()
            }
        }
    }
}

@Composable
internal fun EntryHeading(title: String, subtitle: String, style: TextStyle = CapType.opening) {
    Column(
        Modifier.fillMaxWidth().padding(top = 12.dp),
        verticalArrangement = Arrangement.spacedBy(9.dp),
    ) {
        Text(
            title,
            Modifier.semantics { heading() },
            color = CapTheme.colors.onCanvas,
            style = style,
        )
        Text(subtitle, color = CapTheme.colors.onCanvasSecondary, style = CapType.reading)
    }
}

@Composable
private fun EmailAction(
    text: String,
    onClick: () -> Unit,
    primary: Boolean = false,
    enabled: Boolean = true,
) {
    if (primary) {
        CapPrimaryButton(onClick = onClick, modifier = Modifier.fillMaxWidth(), enabled = enabled) {
            Icon(painterResource(R.drawable.ic_mail), null, Modifier.size(22.dp))
            Text(text)
        }
    } else {
        val colors = CapTheme.colors
        Surface(
            onClick = onClick,
            enabled = enabled,
            shape = RoundedCornerShape(14.dp),
            color = colors.panel,
            contentColor = if (enabled) colors.link else colors.onCanvasSecondary,
        ) {
            Row(
                Modifier.fillMaxWidth().heightIn(min = 56.dp).padding(12.dp),
                horizontalArrangement = Arrangement.spacedBy(10.dp, Alignment.CenterHorizontally),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Icon(painterResource(R.drawable.ic_mail), null, Modifier.size(22.dp))
                Text(text, style = CapType.control)
            }
        }
    }
}

@Composable
private fun AuthStatusMessage(message: String, error: Boolean = false, checking: Boolean = false) {
    val label = if (error) stringResource(R.string.error_text_label, message) else message
    val view = remember { BringIntoViewRequester() }
    val keyboard = WindowInsets.ime.getBottom(LocalDensity.current)
    LaunchedEffect(message, error, keyboard) { if (error) view.bringIntoView() }
    val color = if (error) MaterialTheme.colorScheme.error else CapTheme.colors.link
    Row(
        Modifier.fillMaxWidth()
            .bringIntoViewRequester(view)
            .background(color.copy(alpha = 0.07f), RoundedCornerShape(14.dp))
            .padding(14.dp)
            .then(
                if (error)
                    Modifier.clearAndSetSemantics {
                        contentDescription = label
                        liveRegion = LiveRegionMode.Polite
                    }
                else Modifier.semantics { liveRegion = LiveRegionMode.Polite }
            ),
        horizontalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        if (checking) {
            CircularProgressIndicator(Modifier.size(20.dp), color = color, strokeWidth = 2.dp)
        } else {
            Icon(
                painterResource(if (error) R.drawable.ic_error else R.drawable.ic_cap_check),
                null,
                Modifier.size(20.dp),
                tint = color,
            )
        }
        Text(message, color = color, style = CapType.control.copy(fontSize = 15.sp))
    }
}

@Composable
private fun Legal() {
    val context = LocalContext.current
    val environment = LocalCapEnvironment.current
    Row(
        Modifier.fillMaxWidth().heightIn(min = CapTheme.touchTarget),
        horizontalArrangement = Arrangement.spacedBy(14.dp, Alignment.CenterHorizontally),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        CapTextAction(
            stringResource(R.string.sign_in_terms),
            { openInAppBrowser(context, environment.termsUrl) },
        )
        Text("·", color = CapTheme.colors.onCanvasSecondary)
        CapTextAction(
            stringResource(R.string.sign_in_privacy),
            { openInAppBrowser(context, environment.privacyUrl) },
        )
    }
}

private fun openEmailApp(context: Context) {
    val intent = Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_APP_EMAIL)
    try {
        context.startActivity(intent)
    } catch (_: ActivityNotFoundException) {
        Toast.makeText(context, R.string.sign_in_email_app_unavailable, Toast.LENGTH_LONG).show()
    }
}
