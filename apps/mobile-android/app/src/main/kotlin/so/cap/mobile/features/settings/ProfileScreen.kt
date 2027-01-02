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
import so.cap.mobile.app.ContentMark
import so.cap.mobile.app.SessionModel
import so.cap.mobile.app.Toast
import so.cap.mobile.designsystem.Avatar

@Composable
fun ProfileScreen(session: SessionModel, onDelete: () -> Unit, onBack: (() -> Unit)?) {
    val user = session.bootstrap?.user?.takeIf { it.id == session.credentials.userId }
    val offline = isOffline(session.bootstrapError)
    LoadWhenOnline(session.bootstrapError != null) { session.refreshBootstrap() }
    SettingsPage(
        stringResource(R.string.profile_title),
        onBack,
        onRefresh = { session.reloadBootstrap().join() },
        offline = offline && user != null,
    ) {
        if (user == null) {
            AccountUnavailable(session)
            return@SettingsPage
        }
        ContentMark("settings-profile")
        key(user.id) {
            val model = session.profile
            val shownFirst = user.name.orEmpty()
            val shownLast = user.lastName.orEmpty()
            val first = rememberTextFieldState(shownFirst)
            val last = rememberTextFieldState(shownLast)
            LaunchedEffect(shownFirst) { first.setTextAndPlaceCursorAtEnd(shownFirst) }
            LaunchedEffect(shownLast) { last.setTextAndPlaceCursorAtEnd(shownLast) }
            LaunchedEffect(model.refusal) {
                val refused = model.refusal ?: return@LaunchedEffect
                if (first.text.contentEquals(refused.first))
                    first.setTextAndPlaceCursorAtEnd(shownFirst)
                if (last.text.contentEquals(refused.last))
                    last.setTextAndPlaceCursorAtEnd(shownLast)
            }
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
                enabled = !offline,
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
            val words =
                KeyboardOptions(
                    capitalization = KeyboardCapitalization.Words,
                    imeAction = ImeAction.Done,
                )
            SettingsFields {
                SettingsField(
                    stringResource(R.string.profile_first_name),
                    first,
                    words,
                    locked = offline,
                    onCommit = save,
                )
                SettingsField(
                    stringResource(R.string.profile_last_name),
                    last,
                    words,
                    placeholder = stringResource(R.string.profile_last_name_hint),
                    locked = offline,
                    onCommit = save,
                )
            }
            SettingsGroup(note = stringResource(R.string.profile_email_note)) {
                SettingsRow(stringResource(R.string.profile_email), value = user.email)
            }
            SettingsGroup {
                SettingsRow(stringResource(R.string.delete_account_title), onClick = onDelete)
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
                error,
            ) {
                session.reloadBootstrap()
            }
        }
}
