package so.cap.mobile.features.cap

import androidx.compose.animation.animateColorAsState
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsFocusedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.text.BasicSecureTextField
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.foundation.text.input.rememberTextFieldState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.LocalContentColor
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.autofill.ContentType
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.contentType
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import so.cap.kit.CapApiError
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.ErrorText
import so.cap.mobile.designsystem.InkButton

@Composable
internal fun PasswordGate(model: CapDetailModel) {
    val password = rememberTextFieldState()
    val focus = remember { FocusRequester() }
    val canSubmit = password.text.isNotBlank() && !model.isUnlocking
    LaunchedEffect(Unit) { focus.requestFocus() }
    Column(
        modifier =
            Modifier.fillMaxWidth()
                .verticalScroll(rememberScrollState())
                .imePadding()
                .padding(24.dp)
                .padding(top = 40.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        Column(
            modifier = Modifier.widthIn(max = 440.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(20.dp),
        ) {
            Box(
                Modifier.size(76.dp)
                    .background(MaterialTheme.colorScheme.surfaceVariant, CircleShape)
                    .clearAndSetSemantics {},
                contentAlignment = Alignment.Center,
            ) {
                Icon(
                    painterResource(R.drawable.ic_lock),
                    contentDescription = null,
                    modifier = Modifier.size(30.dp),
                    tint = MaterialTheme.colorScheme.primary,
                )
            }
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Text(
                    stringResource(R.string.cap_password_title),
                    modifier = Modifier.fillMaxWidth(),
                    style = CapType.title2.copy(fontWeight = FontWeight.Bold),
                    textAlign = TextAlign.Center,
                )
                Text(
                    stringResource(R.string.cap_password_message),
                    modifier = Modifier.fillMaxWidth(),
                    style = CapType.body,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    textAlign = TextAlign.Center,
                )
            }
            Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
                PasswordField(
                    password = password,
                    label = stringResource(R.string.cap_password_label),
                    contentType = ContentType.Password,
                    imeAction = ImeAction.Go,
                    modifier = Modifier.focusRequester(focus),
                    onSubmit = { model.unlock(password.text.toString()) },
                )
                model.unlockError?.let { ErrorText(unlockMessage(it)) }
                InkButton(
                    onClick = { model.unlock(password.text.toString()) },
                    enabled = canSubmit,
                ) {
                    if (model.isUnlocking) {
                        CircularProgressIndicator(
                            modifier = Modifier.size(20.dp).clearAndSetSemantics {},
                            color = LocalContentColor.current,
                            strokeWidth = 2.dp,
                        )
                    }
                    Text(stringResource(R.string.cap_password_watch))
                }
            }
        }
    }
}

@Composable
private fun unlockMessage(error: CapApiError): String =
    when (error) {
        CapApiError.Forbidden -> stringResource(R.string.cap_password_wrong)
        CapApiError.BadRequest -> stringResource(R.string.cap_password_too_many)
        else -> error.description
    }

@Composable
internal fun PasswordField(
    password: TextFieldState,
    label: String,
    contentType: ContentType,
    imeAction: ImeAction,
    modifier: Modifier,
    onSubmit: () -> Unit,
) {
    val interactions = remember { MutableInteractionSource() }
    val focused by interactions.collectIsFocusedAsState()
    val ink = MaterialTheme.colorScheme.onSurface
    val ring by
        animateColorAsState(
            targetValue = if (focused) ink.copy(alpha = 0.25f) else Color.Transparent,
            animationSpec = CapMotion.focus(),
        )
    BasicSecureTextField(
        state = password,
        modifier =
            modifier.fillMaxWidth().semantics {
                contentDescription = label
                this.contentType = contentType
            },
        textStyle = CapType.body.copy(color = ink),
        keyboardOptions =
            KeyboardOptions(keyboardType = KeyboardType.Password, imeAction = imeAction),
        onKeyboardAction = { onSubmit() },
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
                if (password.text.isEmpty()) {
                    Text(
                        text = label,
                        color = MaterialTheme.colorScheme.outline,
                        style = CapType.body,
                    )
                }
                field()
            }
        },
    )
}
