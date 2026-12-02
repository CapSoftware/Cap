package so.cap.mobile.features.cap

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.input.rememberTextFieldState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.ModalBottomSheetProperties
import androidx.compose.material3.SheetValue
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.rememberBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.ui.Modifier
import androidx.compose.ui.autofill.ContentType
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.launch
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.features.home.SheetHeader
import so.cap.mobile.features.home.rememberSheetFocus

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun PasswordSheet(
    isProtected: Boolean,
    isSaving: Boolean,
    onSave: suspend (String?) -> Boolean,
    onDismiss: () -> Unit,
) {
    val password = rememberTextFieldState()
    val tooLong = password.text.trim().length > CapManagement.MAX_PASSWORD
    val scope = rememberCoroutineScope()
    val save: (String?) -> Unit = { value ->
        if (!isSaving) scope.launch { if (onSave(value?.trim()?.ifEmpty { null })) onDismiss() }
    }
    val sheetState =
        rememberBottomSheetState(
            SheetValue.Hidden,
            setOf(SheetValue.Hidden, SheetValue.Expanded),
            confirmValueChange = { it != SheetValue.Hidden || !isSaving },
        )
    ModalBottomSheet(
        onDismissRequest = onDismiss,
        sheetState = sheetState,
        properties = ModalBottomSheetProperties(shouldDismissOnBackPress = !isSaving),
    ) {
        Column(modifier = Modifier.fillMaxWidth().padding(horizontal = CapTheme.spacing)) {
            SheetHeader(
                title =
                    stringResource(
                        if (isProtected) R.string.cap_password_sheet_title
                        else R.string.cap_action_add_password
                    ),
                confirmLabel = stringResource(R.string.action_save),
                confirmIcon = R.drawable.ic_check,
                confirmEnabled = password.text.isNotBlank() && !tooLong,
                isWorking = isSaving,
                onCancel = onDismiss,
                onConfirm = { save(password.text.toString()) },
            )
            Column(
                modifier =
                    Modifier.weight(1f, fill = false)
                        .verticalScroll(rememberScrollState())
                        .padding(top = 16.dp, bottom = 24.dp),
                verticalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                val focus = rememberSheetFocus()
                PasswordField(
                    password = password,
                    label =
                        stringResource(
                            if (isProtected) R.string.cap_password_new
                            else R.string.cap_password_label
                        ),
                    contentType = ContentType.NewPassword,
                    imeAction = ImeAction.Done,
                    modifier = Modifier.focusRequester(focus),
                    onSubmit = {
                        if (password.text.isNotBlank() && !tooLong) save(password.text.toString())
                    },
                )
                if (tooLong) {
                    Text(
                        text =
                            pluralStringResource(
                                R.plurals.cap_password_too_long,
                                CapManagement.MAX_PASSWORD,
                                CapManagement.MAX_PASSWORD,
                            ),
                        color = MaterialTheme.colorScheme.error,
                        style = CapType.footnote,
                    )
                }
                Text(
                    text = stringResource(R.string.cap_password_footer),
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    style = CapType.footnote,
                )
                if (isProtected) {
                    TextButton(
                        onClick = { save(null) },
                        enabled = !isSaving,
                        colors =
                            ButtonDefaults.textButtonColors(
                                contentColor = MaterialTheme.colorScheme.error
                            ),
                    ) {
                        Text(stringResource(R.string.cap_password_remove))
                    }
                }
            }
        }
    }
}
