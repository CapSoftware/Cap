package so.cap.mobile.features.settings

import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.input.rememberTextFieldState
import androidx.compose.foundation.text.input.setTextAndPlaceCursorAtEnd
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.key
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.unit.dp
import so.cap.mobile.R
import so.cap.mobile.app.SessionModel
import so.cap.mobile.app.Toast
import so.cap.mobile.designsystem.Avatar

@Composable
fun ProfileScreen(session: SessionModel, onDelete: () -> Unit, onBack: (() -> Unit)?) {
    val user = session.bootstrap?.user?.takeIf { it.id == session.credentials.userId }
    SettingsPage(stringResource(R.string.profile_title), onBack) {
        if (user == null) {
            AccountUnavailable(session)
            return@SettingsPage
        }
        key(user.id) {
            val model = session.profile
            val shownFirst = user.name.orEmpty()
            val shownLast = user.lastName.orEmpty()
            val first = rememberTextFieldState(shownFirst)
            val last = rememberTextFieldState(shownLast)
            LaunchedEffect(shownFirst) { first.setTextAndPlaceCursorAtEnd(shownFirst) }
            LaunchedEffect(shownLast) { last.setTextAndPlaceCursorAtEnd(shownLast) }
            val changed = stringResource(R.string.profile_updated)
            val undo = stringResource(R.string.settings_undo)
            val invalid = stringResource(R.string.profile_name_invalid)
            val photoChanged = stringResource(R.string.profile_photo_updated)
            val photoRemoved = stringResource(R.string.profile_photo_removed)
            val save: () -> Unit = {
                if (ProfileModel.isValidFirstName(first.text.toString())) {
                    model.save(first.text.toString(), last.text.toString(), changed, undo)
                } else {
                    first.setTextAndPlaceCursorAtEnd(shownFirst)
                    session.toasts.show(invalid, style = Toast.Style.Info)
                }
            }
            SettingsPhoto(
                label = stringResource(R.string.profile_change_photo),
                hasPhoto = !user.imageUrl.isNullOrBlank() || model.photo != null,
                round = true,
                local = model.photo,
                working = model.isUpdatingImage,
                toasts = session.toasts,
                onUse = { photo ->
                    model.updateImage(
                        { session.api.updateProfileImage(photo.upload) },
                        photoChanged,
                        photo.image,
                    )
                },
                onRemove = {
                    model.updateImage({ session.api.removeProfileImage() }, photoRemoved)
                },
            ) {
                Avatar(user.displayName, user.imageUrl, size = 112.dp)
            }
            SettingsGroup(note = stringResource(R.string.profile_email_note)) {
                SettingsText(
                    title = stringResource(R.string.profile_first_name),
                    state = first,
                    keyboardOptions =
                        KeyboardOptions(
                            capitalization = KeyboardCapitalization.Words,
                            imeAction = ImeAction.Done,
                        ),
                    onCommit = save,
                )
                SettingsText(
                    title = stringResource(R.string.profile_last_name),
                    state = last,
                    hint = stringResource(R.string.profile_last_name_hint),
                    keyboardOptions =
                        KeyboardOptions(
                            capitalization = KeyboardCapitalization.Words,
                            imeAction = ImeAction.Done,
                        ),
                    onCommit = save,
                )
                SettingsFact(stringResource(R.string.profile_email), user.email)
            }
            SettingsGroup {
                SettingsAction(
                    stringResource(R.string.delete_account_title),
                    destructive = true,
                    onClick = onDelete,
                )
            }
        }
    }
}

@Composable
internal fun AccountUnavailable(session: SessionModel) {
    val error = session.bootstrapError
    if (error == null) SettingsLoading()
    else
        SettingsGroup {
            SettingsFailure(
                stringResource(R.string.settings_account_unavailable),
                error.description,
            ) {
                session.reloadBootstrap()
            }
        }
}
