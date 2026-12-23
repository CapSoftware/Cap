package so.cap.mobile.features.home

import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.input.InputTransformation
import androidx.compose.foundation.text.input.TextFieldLineLimits
import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.OutlinedTextFieldDefaults
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapButton
import so.cap.mobile.designsystem.CapButtonSize
import so.cap.mobile.designsystem.CapButtonStyle
import so.cap.mobile.designsystem.CapSheet
import so.cap.mobile.designsystem.CapSpinner
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType

@Composable
internal fun LibrarySheet(
    title: String,
    onDismiss: () -> Unit,
    closeLabel: String = stringResource(R.string.action_cancel),
    working: Boolean = false,
    closeEnabled: Boolean = !working,
    content: @Composable ColumnScope.() -> Unit,
) {
    CapSheet(
        onDismiss = onDismiss,
        title = title,
        dismissible = !working,
        action = {
            if (working) CapSpinner()
            CapButton(
                closeLabel,
                { close() },
                style = CapButtonStyle.Plain,
                size = CapButtonSize.Medium,
                enabled = closeEnabled,
            )
        },
    ) {
        content()
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun LibraryField(
    state: TextFieldState,
    label: String,
    icon: Int,
    keyboardOptions: KeyboardOptions,
    onSubmit: () -> Unit,
    inputTransformation: InputTransformation? = null,
    working: Boolean,
    error: String?,
) {
    val focus = rememberSheetFocus()
    OutlinedTextField(
        state = state,
        modifier =
            Modifier.fillMaxWidth().focusRequester(focus).semantics { contentDescription = label },
        inputTransformation = inputTransformation,
        textStyle = CapType.bodyText,
        keyboardOptions = keyboardOptions,
        onKeyboardAction = { if (!working) onSubmit() },
        lineLimits = TextFieldLineLimits.SingleLine,
        readOnly = working,
        isError = error != null,
        leadingIcon = { Icon(painterResource(icon), contentDescription = null) },
        placeholder = { Text(label, style = CapType.bodyText) },
        colors =
            OutlinedTextFieldDefaults.colors(
                focusedContainerColor = CapTheme.colors.panel,
                unfocusedContainerColor = CapTheme.colors.panel,
                focusedBorderColor = CapTheme.colors.focus,
                unfocusedBorderColor = CapTheme.colors.hairline,
            ),
    )
    if (error != null) SheetError(error)
}
