package so.cap.mobile.features.settings

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.input.rememberTextFieldState
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.launch
import so.cap.kit.CapApiException
import so.cap.mobile.R
import so.cap.mobile.app.SessionModel
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.ErrorText

@Composable
fun DeleteAccountScreen(session: SessionModel, onSignOut: () -> Unit, onBack: () -> Unit) {
    val confirmation = rememberTextFieldState()
    var isDeleting by remember { mutableStateOf(false) }
    var confirming by rememberSaveable { mutableStateOf(false) }
    var error by rememberSaveable { mutableStateOf<String?>(null) }
    val scope = rememberCoroutineScope()

    fun delete() {
        isDeleting = true
        error = null
        scope.launch {
            try {
                session.api.requestAccountDeletion()
                onSignOut()
            } catch (failure: CapApiException) {
                error = failure.error.description
            } finally {
                isDeleting = false
            }
        }
    }

    SettingsPage(title = stringResource(R.string.delete_account_title), onBack = onBack) {
        SettingsSection {
            Column(
                modifier = Modifier.fillMaxWidth().padding(16.dp),
                verticalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                Icon(
                    painter = painterResource(R.drawable.ic_report),
                    contentDescription = null,
                    modifier = Modifier.size(40.dp),
                    tint = MaterialTheme.colorScheme.error,
                )
                Text(
                    text = stringResource(R.string.delete_account_heading),
                    modifier = Modifier.semantics { heading() },
                    style = CapType.title3.copy(fontWeight = FontWeight.Bold),
                )
                Text(
                    text = stringResource(R.string.delete_account_body),
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    style = CapType.body,
                )
            }
        }
        SettingsSection(footer = stringResource(R.string.delete_account_footer)) {
            SettingsField(
                state = confirmation,
                label = stringResource(R.string.delete_account_placeholder),
                keyboardOptions =
                    KeyboardOptions(
                        capitalization = KeyboardCapitalization.Characters,
                        autoCorrectEnabled = false,
                    ),
            )
        }
        error?.let { ErrorText(it, modifier = Modifier.padding(horizontal = 16.dp)) }
        SettingsSection {
            SettingsRow(
                icon = R.drawable.ic_delete,
                label = stringResource(R.string.delete_account_request),
                color = MaterialTheme.colorScheme.error,
                onClick = { confirming = true },
                enabled = confirmation.text.toString() == CONFIRMATION && !isDeleting,
            ) {
                if (isDeleting) SettingsSpinner()
            }
        }
    }

    if (confirming) {
        AlertDialog(
            onDismissRequest = { confirming = false },
            title = { Text(stringResource(R.string.delete_account_confirm_title)) },
            text = { Text(stringResource(R.string.delete_account_confirm_message)) },
            confirmButton = {
                TextButton(
                    onClick = {
                        confirming = false
                        delete()
                    }
                ) {
                    Text(
                        text = stringResource(R.string.delete_account_confirm),
                        color = MaterialTheme.colorScheme.error,
                    )
                }
            },
            dismissButton = {
                TextButton(onClick = { confirming = false }) {
                    Text(stringResource(R.string.settings_cancel))
                }
            },
        )
    }
}

private const val CONFIRMATION = "DELETE"
