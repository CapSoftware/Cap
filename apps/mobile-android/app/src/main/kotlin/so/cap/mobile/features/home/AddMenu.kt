package so.cap.mobile.features.home

import androidx.annotation.DrawableRes
import androidx.annotation.StringRes
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.width
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapIconButton
import so.cap.mobile.designsystem.CapPrimaryButton
import so.cap.mobile.designsystem.CapType

enum class AddAction(@StringRes val label: Int, @DrawableRes val icon: Int) {
    Record(R.string.add_record, R.drawable.ic_radio_button_checked),
    OpenLink(R.string.add_open_link, R.drawable.ic_link),
    NewFolder(R.string.add_new_folder, R.drawable.ic_create_new_folder),
    UploadPhotos(R.string.add_upload_photos, R.drawable.ic_photo_library),
    UploadFiles(R.string.add_upload_files, R.drawable.ic_upload_file),
    ImportLoom(R.string.add_import_loom, R.drawable.ic_download),
}

@Composable
fun AddMenu(
    showsNewFolder: Boolean,
    onAction: (AddAction) -> Unit,
    modifier: Modifier = Modifier,
    prominent: Boolean = false,
) {
    var expanded by rememberSaveable { mutableStateOf(false) }
    val label = stringResource(R.string.add_label)
    if (prominent) {
        CapPrimaryButton(
            onClick = { expanded = true },
            modifier = modifier.fillMaxWidth().semantics { contentDescription = label },
        ) {
            Icon(painterResource(R.drawable.ic_add), contentDescription = null)
            Spacer(Modifier.width(8.dp))
            Text(label, style = CapType.control)
        }
    } else {
        CapIconButton(R.drawable.ic_add, label, onClick = { expanded = true }, modifier = modifier)
    }
    if (!expanded) return
    LibrarySheet(title = label, onDismiss = { expanded = false }) {
        AddAction.entries
            .filter { showsNewFolder || it != AddAction.NewFolder }
            .forEach { action ->
                LibraryAction(
                    label = stringResource(action.label),
                    icon = action.icon,
                    onClick = {
                        expanded = false
                        onAction(action)
                    },
                    chevron = true,
                )
            }
    }
}
