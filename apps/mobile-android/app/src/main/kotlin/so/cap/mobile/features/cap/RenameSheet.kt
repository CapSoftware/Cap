package so.cap.mobile.features.cap

import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.input.rememberTextFieldState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.unit.dp
import so.cap.kit.CapApiError
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapButton
import so.cap.mobile.designsystem.CapField
import so.cap.mobile.designsystem.CapSheet
import so.cap.mobile.features.home.rememberSheetFocus

@Composable
internal fun RenameSheet(
    title: String,
    onSave: suspend (String) -> CapApiError?,
    onDismiss: () -> Unit,
) {
    val saving = rememberSheetTask()
    CapSheet(
        onDismiss = onDismiss,
        title = stringResource(R.string.cap_rename_title),
        dismissible = !saving.isRunning,
        closeLabel = stringResource(R.string.action_cancel),
    ) {
        val state = rememberTextFieldState(title)
        val canSave = state.text.isNotBlank()
        val save = { if (canSave) saving.run { onSave(state.text.toString()) } }
        LaunchedEffect(saving.isDone) { if (saving.isDone) close() }
        CapField(
            state,
            stringResource(R.string.cap_rename_field),
            modifier = Modifier.focusRequester(rememberSheetFocus()),
            showsLabel = false,
            problem = saving.problem?.description,
            clearable = true,
            keyboardOptions =
                KeyboardOptions(
                    capitalization = KeyboardCapitalization.Sentences,
                    imeAction = ImeAction.Done,
                ),
            onSubmit = save,
        )
        CapButton(
            stringResource(R.string.action_save),
            onClick = save,
            modifier = Modifier.fillMaxWidth().padding(top = 20.dp),
            enabled = canSave,
            loading = saving.isRunning,
        )
    }
}
