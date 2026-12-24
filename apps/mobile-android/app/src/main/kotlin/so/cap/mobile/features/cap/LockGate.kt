package so.cap.mobile.features.cap

import androidx.compose.animation.core.Animatable
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.input.rememberTextFieldState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.autofill.ContentType
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import so.cap.kit.CapApiError
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapButton
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.rememberCapHaptics

@Composable
internal fun PasswordGate(model: CapDetailModel) {
    val colors = CapTheme.colors
    val haptics = rememberCapHaptics()
    val password = rememberTextFieldState()
    val focus = remember { FocusRequester() }
    val shake = remember { Animatable(0f) }
    val canSubmit = password.text.isNotBlank() && !model.isUnlocking
    LaunchedEffect(Unit) { focus.requestFocus() }
    LaunchedEffect(model.unlockError) {
        if (model.unlockError != null) {
            haptics.reject()
            shake.animateTo(0f, CapMotion.bouncy(), initialVelocity = SHAKE)
        }
    }
    val submit = { if (canSubmit) model.unlock(password.text.toString()) }
    BoxWithConstraints(
        Modifier.fillMaxSize().background(colors.viewer).imePadding(),
        contentAlignment = Alignment.Center,
    ) {
        val showsMessage = maxHeight >= ROOM_FOR_MESSAGE
        Column(
            Modifier.widthIn(max = 420.dp)
                .fillMaxWidth()
                .heightIn(min = maxHeight)
                .verticalScroll(rememberScrollState())
                .padding(horizontal = 24.dp, vertical = 20.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.Center,
        ) {
            Text(
                stringResource(R.string.cap_password_title),
                modifier = Modifier.semantics { heading() },
                color = Color.White,
                style = CapType.panelHeading,
                textAlign = TextAlign.Center,
            )
            if (showsMessage) {
                Text(
                    stringResource(R.string.cap_password_message),
                    modifier = Modifier.padding(top = 6.dp),
                    color = Color.White.copy(alpha = 0.76f),
                    style = CapType.bodyText,
                    textAlign = TextAlign.Center,
                )
            }
            val problem = model.unlockError?.let { unlockProblem(it) }
            PasswordField(
                password = password,
                label = stringResource(R.string.cap_password_label),
                contentType = ContentType.Password,
                imeAction = ImeAction.Go,
                modifier =
                    Modifier.padding(top = 20.dp).focusRequester(focus).graphicsLayer {
                        translationX = shake.value.dp.toPx()
                    },
                onViewer = true,
                problem = problem,
                onSubmit = { submit() },
            )
            problem?.let { UnlockError(it) }
            CapButton(
                stringResource(R.string.cap_password_watch),
                onClick = { submit() },
                modifier = Modifier.fillMaxWidth().padding(top = 12.dp),
                enabled = canSubmit || model.isUnlocking,
                loading = model.isUnlocking,
            )
        }
    }
}

@Composable
private fun unlockProblem(error: CapApiError): String =
    when (error) {
        CapApiError.Forbidden -> stringResource(R.string.cap_password_wrong)
        CapApiError.BadRequest -> stringResource(R.string.cap_password_too_many)
        else -> error.description
    }

@Composable
private fun UnlockError(message: String) {
    val label = stringResource(R.string.error_text_label, message)
    Text(
        message,
        color = Color.White,
        style = CapType.bodyText,
        modifier =
            Modifier.fillMaxWidth().padding(top = 10.dp).clearAndSetSemantics {
                contentDescription = label
                liveRegion = LiveRegionMode.Polite
            },
    )
}

private const val SHAKE = 900f
private val ROOM_FOR_MESSAGE = 400.dp
