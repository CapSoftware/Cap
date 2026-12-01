package so.cap.mobile.features.settings

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.input.rememberTextFieldState
import androidx.compose.foundation.text.input.setTextAndPlaceCursorAtEnd
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.unit.dp
import so.cap.mobile.R
import so.cap.mobile.app.SessionModel
import so.cap.mobile.designsystem.Avatar
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.ErrorText

@Composable
fun ProfileScreen(session: SessionModel, onBack: () -> Unit) {
    val user = session.bootstrap?.user
    val firstName = rememberTextFieldState()
    val lastName = rememberTextFieldState()
    var loaded by rememberSaveable { mutableStateOf(false) }
    val model = remember(session) { ProfileModel(session) }
    val nameError = stringResource(R.string.profile_name_error)
    val updated = stringResource(R.string.profile_updated)
    val photoUpdated = stringResource(R.string.profile_photo_updated)
    val photoRemoved = stringResource(R.string.profile_photo_removed)

    LaunchedEffect(user) {
        if (loaded || user == null) return@LaunchedEffect
        firstName.setTextAndPlaceCursorAtEnd(user.name.orEmpty())
        lastName.setTextAndPlaceCursorAtEnd(user.lastName.orEmpty())
        loaded = true
    }

    val first = firstName.text.trim().toString()
    val last = lastName.text.trim().toString()
    val hasChanges =
        user != null && (first != user.name.orEmpty() || last != user.lastName.orEmpty())

    SettingsPage(
        title = stringResource(R.string.profile_title),
        onBack = onBack,
        actions = {
            SettingsSaveAction(
                saving = model.isSaving,
                enabled = hasChanges && first.isNotEmpty(),
                onSave = { model.save(first, last, nameError, updated) },
            )
        },
    ) {
        Box(modifier = Modifier.fillMaxWidth(), contentAlignment = Alignment.Center) {
            ImagePickerControl(
                title = stringResource(R.string.profile_photo),
                hasImage = user?.imageUrl != null,
                isWorking = model.isUpdatingImage,
                toasts = session.toasts,
                onPick = { image ->
                    model.updateImage({ session.api.updateProfileImage(image) }, photoUpdated)
                },
                onRemove = {
                    model.updateImage({ session.api.removeProfileImage() }, photoRemoved)
                },
            ) {
                Avatar(name = user?.displayName.orEmpty(), imageUrl = user?.imageUrl, size = 96.dp)
            }
        }
        SettingsSection(title = stringResource(R.string.profile_name)) {
            SettingsField(
                state = firstName,
                label = stringResource(R.string.profile_first_name),
                keyboardOptions =
                    KeyboardOptions(
                        capitalization = KeyboardCapitalization.Words,
                        imeAction = ImeAction.Next,
                    ),
            )
            HorizontalDivider(modifier = Modifier.padding(start = 16.dp))
            SettingsField(
                state = lastName,
                label = stringResource(R.string.profile_last_name),
                keyboardOptions =
                    KeyboardOptions(
                        capitalization = KeyboardCapitalization.Words,
                        imeAction = ImeAction.Done,
                    ),
            )
        }
        SettingsSection(title = stringResource(R.string.profile_email)) {
            Box(modifier = Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 14.dp)) {
                SelectionContainer {
                    Text(
                        text = user?.email.orEmpty(),
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        style = CapType.body,
                    )
                }
            }
        }
        model.error?.let { ErrorText(it, modifier = Modifier.padding(horizontal = 16.dp)) }
    }
}
