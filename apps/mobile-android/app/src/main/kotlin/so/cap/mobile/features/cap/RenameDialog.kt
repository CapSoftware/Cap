package so.cap.mobile.features.cap

import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.input.rememberTextFieldState
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardCapitalization
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapAlert
import so.cap.mobile.designsystem.CapField
import so.cap.mobile.features.home.rememberSheetFocus

@Composable
internal fun RenameDialog(title: String, onSave: (String) -> Unit, onDismiss: () -> Unit) {
    val state = rememberTextFieldState(title)
    val save = { if (state.text.isNotBlank()) onSave(state.text.toString()) }
    CapAlert(
        title = stringResource(R.string.cap_rename_title),
        confirm = stringResource(R.string.action_save),
        onConfirm = save,
        onDismiss = onDismiss,
        confirmEnabled = state.text.isNotBlank(),
    ) {
        val focus = rememberSheetFocus()
        CapField(
            state,
            stringResource(R.string.cap_rename_field),
            modifier = Modifier.focusRequester(focus),
            showsLabel = false,
            clearable = true,
            keyboardOptions =
                KeyboardOptions(
                    capitalization = KeyboardCapitalization.Sentences,
                    imeAction = ImeAction.Done,
                ),
            onSubmit = save,
        )
    }
}
