package so.cap.mobile.features.cap

import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.input.rememberTextFieldState
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardCapitalization
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.features.home.SheetField
import so.cap.mobile.features.home.rememberSheetFocus

@Composable
internal fun RenameDialog(title: String, onSave: (String) -> Unit, onDismiss: () -> Unit) {
    val state = rememberTextFieldState(title)
    val save = { onSave(state.text.toString()) }
    AlertDialog(
        onDismissRequest = onDismiss,
        containerColor = CapTheme.colors.canvas,
        title = { Text(stringResource(R.string.cap_rename_title), style = CapType.panelHeading) },
        text = {
            val focus = rememberSheetFocus()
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
        },
        confirmButton = {
            TextButton(onClick = save) { Text(stringResource(R.string.action_save)) }
        },
        dismissButton = {
            TextButton(onClick = onDismiss) { Text(stringResource(R.string.action_cancel)) }
        },
    )
}
