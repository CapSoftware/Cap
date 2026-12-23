package so.cap.mobile.features.settings

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.relocation.BringIntoViewRequester
import androidx.compose.foundation.relocation.bringIntoViewRequester
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardCapitalization
import so.cap.kit.MemberRole
import so.cap.mobile.R
import so.cap.mobile.app.PhoneStorage
import so.cap.mobile.app.SessionModel
import so.cap.mobile.designsystem.CapButton
import so.cap.mobile.designsystem.CapButtonStyle

@Composable
fun DeleteAccountScreen(
    session: SessionModel,
    storage: PhoneStorage,
    onSignOut: () -> Unit,
    onBack: (() -> Unit)?,
) {
    val model = remember(session) { AccountDeletionModel(session) }
    val confirmation = remember(session) { TextFieldState() }
    var confirming by remember(session) { mutableStateOf(false) }
    val focus = LocalFocusManager.current
    val use by storage.latest.collectAsState()
    LaunchedEffect(storage) { storage.measure() }
    val account = session.bootstrap?.user?.takeIf { it.id == session.credentials.userId }
    val matches = confirmation.text.toString() == CONFIRMATION
    if (model.isDeleting) {
        BackHandler {}
        SettingsBusy(stringResource(R.string.delete_account_requesting))
        return
    }
    SettingsPage(stringResource(R.string.delete_account_title), onBack) {
        if (account == null) {
            AccountUnavailable(session)
            return@SettingsPage
        }
        SettingsLead(
            stringResource(R.string.delete_account_heading),
            stringResource(R.string.delete_account_footer),
        )
        SettingsGroup {
            SettingsRow(
                stringResource(R.string.delete_account_caps),
                detail = stringResource(R.string.delete_account_caps_detail),
            )
            session.bootstrap
                ?.organizations
                .orEmpty()
                .filter { it.role == MemberRole.OWNER }
                .forEach {
                    key(it.id) {
                        SettingsRow(
                            it.name,
                            detail = stringResource(R.string.delete_account_organisation_detail),
                        )
                    }
                }
            use?.let { phoneOnly(it) }
                ?.let {
                    SettingsRow(
                        stringResource(R.string.delete_account_phone),
                        detail = stringResource(R.string.delete_account_phone_detail, it),
                    )
                }
        }
        val button = remember { BringIntoViewRequester() }
        LaunchedEffect(matches) { if (matches) button.bringIntoView() }
        SettingsFields {
            SettingsField(
                label = stringResource(R.string.delete_account_placeholder, CONFIRMATION),
                state = confirmation,
                keyboardOptions =
                    KeyboardOptions(
                        capitalization = KeyboardCapitalization.Characters,
                        autoCorrectEnabled = false,
                        imeAction = ImeAction.Done,
                    ),
                problem =
                    model.error?.let { stringResource(R.string.delete_account_error_detail, it) },
            )
            CapButton(
                stringResource(
                    if (model.error == null) R.string.delete_account_request
                    else R.string.settings_retry
                ),
                {
                    focus.clearFocus()
                    confirming = true
                },
                Modifier.fillMaxWidth().bringIntoViewRequester(button),
                style = CapButtonStyle.Destructive,
                enabled = matches,
            )
        }
    }
    if (confirming && matches && account != null) {
        SettingsSheet(
            stringResource(R.string.delete_account_confirm_title),
            { confirming = false },
        ) {
            SettingsNote(stringResource(R.string.delete_account_confirm_message, account.email))
            SettingsSheetActions(
                keep = stringResource(R.string.delete_account_keep),
                act = stringResource(R.string.delete_account_confirm),
                onAct = { model.delete(onSignOut) },
            )
        }
    }
}

private const val CONFIRMATION = "DELETE"
