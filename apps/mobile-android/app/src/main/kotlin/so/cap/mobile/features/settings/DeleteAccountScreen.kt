package so.cap.mobile.features.settings

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.unit.dp
import so.cap.mobile.R
import so.cap.mobile.app.SessionModel
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapPrimaryButton
import so.cap.mobile.designsystem.CapTextAction
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType

@Composable
fun DeleteAccountScreen(session: SessionModel, onSignOut: () -> Unit, onBack: () -> Unit) {
    val model = remember(session) { AccountDeletionModel(session) }
    val confirmation = remember(session) { TextFieldState() }
    var confirming by remember(session) { mutableStateOf(false) }
    val focus = LocalFocusManager.current
    val account = session.bootstrap?.user?.takeIf { it.id == session.credentials.userId }
    val matches = confirmation.text.toString() == CONFIRMATION
    if (model.isDeleting) {
        BackHandler {}
        SettingsBusy(stringResource(R.string.delete_account_requesting))
        return
    }
    SettingsPage(
        title = stringResource(R.string.delete_account_title),
        onBack = onBack,
        footer = {
            Button(
                onClick = {
                    focus.clearFocus()
                    confirming = true
                },
                enabled = account != null && matches,
                modifier = Modifier.fillMaxWidth().heightIn(min = 56.dp),
                shape = RoundedCornerShape(CapTheme.actionRadius),
                colors =
                    ButtonDefaults.buttonColors(
                        containerColor = MaterialTheme.colorScheme.error,
                        contentColor = MaterialTheme.colorScheme.onError,
                        disabledContainerColor = CapTheme.colors.panel,
                        disabledContentColor = CapTheme.colors.onCanvasSecondary,
                    ),
            ) {
                Text(
                    stringResource(
                        if (model.error == null) R.string.delete_account_request
                        else R.string.settings_try_again
                    ),
                    style = CapType.control,
                )
            }
            if (!confirming)
                CapTextAction(
                    stringResource(R.string.settings_cancel),
                    onBack,
                    Modifier.fillMaxWidth(),
                )
        },
    ) {
        val failure = model.error
        SettingsHeading(
            stringResource(
                if (failure == null) R.string.delete_account_heading
                else R.string.delete_account_error
            )
        )
        if (failure != null) SettingsError(failure)
        Text(
            stringResource(R.string.delete_account_body),
            style = CapType.reading,
            color = CapTheme.colors.onCanvasSecondary,
        )
        SettingsNote(
            stringResource(R.string.delete_account_footer),
            Modifier.padding(vertical = 12.dp),
        )
        if (account == null) {
            val error = session.bootstrapError
            if (error == null) SettingsLoading()
            else
                SettingsFailure(
                    stringResource(R.string.settings_account_unavailable),
                    error.description,
                ) {
                    session.reloadBootstrap()
                }
        } else {
            SettingsField(
                state = confirmation,
                label = stringResource(R.string.delete_account_placeholder, CONFIRMATION),
                enabled = !confirming,
                keyboardOptions =
                    KeyboardOptions(
                        capitalization = KeyboardCapitalization.Characters,
                        autoCorrectEnabled = false,
                        imeAction = ImeAction.Done,
                    ),
            )
        }
    }
    if (confirming && matches && account != null) {
        SettingsSheet(
            stringResource(R.string.delete_account_confirm_title),
            { confirming = false },
        ) {
            Icon(
                painterResource(CapIcons.Warning),
                null,
                Modifier.size(24.dp),
                tint = MaterialTheme.colorScheme.error,
            )
            SettingsNote(stringResource(R.string.delete_account_confirm_message, account.email))
            CapPrimaryButton(
                stringResource(R.string.delete_account_keep),
                { confirming = false },
                Modifier.fillMaxWidth(),
            )
            DestructiveAction(stringResource(R.string.delete_account_confirm)) {
                confirming = false
                model.delete(onSignOut)
            }
        }
    }
}

private const val CONFIRMATION = "DELETE"
