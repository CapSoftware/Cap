package so.cap.mobile.features.home

import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.input.InputTransformation
import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.res.stringResource
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapButton
import so.cap.mobile.designsystem.CapButtonSize
import so.cap.mobile.designsystem.CapButtonStyle
import so.cap.mobile.designsystem.CapField
import so.cap.mobile.designsystem.CapSheet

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

@Composable
internal fun LibraryField(
    state: TextFieldState,
    label: String,
    keyboardOptions: KeyboardOptions,
    onSubmit: () -> Unit,
    problem: String?,
    working: Boolean = false,
    placeholder: String? = null,
    hint: String? = null,
    inputTransformation: InputTransformation? = null,
) {
    CapField(
        state = state,
        label = label,
        modifier = Modifier.focusRequester(rememberSheetFocus()),
        placeholder = placeholder,
        hint = hint,
        problem = problem,
        readOnly = working,
        clearable = !working,
        keyboardOptions = keyboardOptions,
        inputTransformation = inputTransformation,
        onSubmit = { if (!working) onSubmit() },
    )
}
