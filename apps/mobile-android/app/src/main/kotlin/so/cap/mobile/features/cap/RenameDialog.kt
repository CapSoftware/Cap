package so.cap.mobile.features.cap

import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.input.rememberTextFieldState
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.unit.dp
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapButton
import so.cap.mobile.designsystem.CapSheet
import so.cap.mobile.features.home.SheetField
import so.cap.mobile.features.home.rememberSheetFocus

@Composable
internal fun RenameDialog(title: String, onSave: (String) -> Unit, onDismiss: () -> Unit) {
    CapSheet(
        onDismiss = onDismiss,
        title = stringResource(R.string.cap_rename_title),
        closeLabel = stringResource(R.string.action_cancel),
    ) {
        val state = rememberTextFieldState(title)
        val focus = rememberSheetFocus()
        val save = {
            val renamed = state.text.toString()
            if (renamed.isNotBlank()) close { onSave(renamed) }
        }
        SheetField(
            state = state,
            label = stringResource(R.string.cap_rename_field),
            keyboardOptions =
                KeyboardOptions(
                    capitalization = KeyboardCapitalization.Sentences,
                    imeAction = ImeAction.Done,
                ),
            onSubmit = save,
            modifier = Modifier.focusRequester(focus),
        )
        CapButton(
            stringResource(R.string.action_save),
            onClick = save,
            modifier = Modifier.fillMaxWidth().padding(top = 12.dp),
            enabled = state.text.isNotBlank(),
        )
    }
}
