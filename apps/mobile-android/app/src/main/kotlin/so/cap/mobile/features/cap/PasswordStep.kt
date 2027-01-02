package so.cap.mobile.features.cap

import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.text.input.rememberTextFieldState
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.autofill.ContentType
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.unit.dp
import so.cap.kit.CapApiError
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapButton
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.features.home.rememberSheetFocus

@Composable
internal fun PasswordStep(
    isChange: Boolean,
    isSaving: Boolean,
    problem: CapApiError?,
    onSave: (String) -> Unit,
) {
    val password = rememberTextFieldState()
    val focus = rememberSheetFocus()
    val tooLong = password.text.trim().length > CapManagement.MAX_PASSWORD
    val canSave = password.text.isNotBlank() && !tooLong && !isSaving
    val save = { if (canSave) onSave(password.text.trim().toString()) }
    val wrong =
        if (tooLong) {
            pluralStringResource(
                R.plurals.cap_password_too_long,
                CapManagement.MAX_PASSWORD,
                CapManagement.MAX_PASSWORD,
            )
        } else problem?.description
    PasswordField(
        password = password,
        label =
            stringResource(
                if (isChange) R.string.cap_password_new else R.string.cap_password_label
            ),
        contentType = ContentType.NewPassword,
        imeAction = ImeAction.Done,
        modifier = Modifier.focusRequester(focus),
        problem = wrong,
        onSubmit = save,
    )
    Text(
        text = wrong ?: stringResource(R.string.cap_password_footer),
        modifier =
            Modifier.padding(top = 12.dp).semantics {
                if (wrong != null) liveRegion = LiveRegionMode.Polite
            },
        color = if (wrong != null) CapTheme.colors.warning else CapTheme.colors.onCanvasSecondary,
        style = CapType.secondary,
    )
    CapButton(
        stringResource(R.string.action_save),
        onClick = save,
        modifier = Modifier.fillMaxWidth().padding(top = 20.dp),
        enabled = canSave || isSaving,
        loading = isSaving,
    )
}
