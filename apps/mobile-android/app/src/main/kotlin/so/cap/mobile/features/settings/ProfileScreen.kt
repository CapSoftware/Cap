package so.cap.mobile.features.settings

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.input.rememberTextFieldState
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.runtime.Composable
import androidx.compose.runtime.key
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.unit.dp
import so.cap.mobile.R
import so.cap.mobile.app.SessionModel
import so.cap.mobile.designsystem.Avatar

@Composable
fun ProfileScreen(session: SessionModel, onBack: () -> Unit) {
    val title = stringResource(R.string.profile_title)
    val user = session.bootstrap?.user
    if (user == null || user.id != session.credentials.userId) {
        SettingsPage(title = title, onBack = onBack) {
            val error = session.bootstrapError
            if (error == null) SettingsLoading()
            else
                SettingsFailure(
                    stringResource(R.string.settings_account_unavailable),
                    error.description,
                ) {
                    session.reloadBootstrap()
                }
        }
        return
    }
    key(user.id) {
        val firstName = rememberTextFieldState(user.name.orEmpty())
        val lastName = rememberTextFieldState(user.lastName.orEmpty())
        val model = remember(session) { ProfileModel(session) }
        val nameError = stringResource(R.string.profile_name_error)
        val updated = stringResource(R.string.profile_updated)
        val photoUpdated = stringResource(R.string.profile_photo_updated)
        val photoRemoved = stringResource(R.string.profile_photo_removed)
        val first = firstName.text.trim().toString()
        val last = lastName.text.trim().toString()
        val changed = first != user.name.orEmpty() || last != user.lastName.orEmpty()
        val busy = model.isSaving || model.isUpdatingImage
        val focus = LocalFocusManager.current
        SettingsPage(
            title = title,
            onBack = onBack,
            footer = {
                SettingsSaveAction(
                    model.isSaving,
                    changed && first.isNotEmpty() && !busy,
                    model.error != null,
                ) {
                    focus.clearFocus()
                    model.save(first, last, nameError, updated)
                }
            },
        ) {
            Box(Modifier.fillMaxWidth().padding(top = 16.dp), contentAlignment = Alignment.Center) {
                ImagePickerControl(
                    title = stringResource(R.string.profile_photo),
                    label = stringResource(R.string.profile_change_photo),
                    hasImage = !user.imageUrl.isNullOrBlank(),
                    isWorking = busy,
                    toasts = session.toasts,
                    onPick = { image ->
                        model.updateImage({ session.api.updateProfileImage(image) }, photoUpdated)
                    },
                    onRemove = {
                        model.updateImage({ session.api.removeProfileImage() }, photoRemoved)
                    },
                ) {
                    Avatar(user.displayName, user.imageUrl, size = 80.dp)
                }
            }
            SettingsField(
                firstName,
                stringResource(R.string.profile_first_name),
                !busy,
                KeyboardOptions(
                    capitalization = KeyboardCapitalization.Words,
                    imeAction = ImeAction.Next,
                ),
                invalid = changed && first.isEmpty(),
            )
            SettingsField(
                lastName,
                stringResource(R.string.profile_last_name),
                !busy,
                KeyboardOptions(
                    capitalization = KeyboardCapitalization.Words,
                    imeAction = ImeAction.Done,
                ),
            )
            SettingsLabel(stringResource(R.string.profile_email))
            SelectionContainer { SettingsNote(user.email) }
            model.error?.let { SettingsError(it) }
        }
    }
}
