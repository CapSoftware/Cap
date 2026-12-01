package so.cap.mobile.features.home

import androidx.annotation.DrawableRes
import androidx.annotation.StringRes
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.width
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import so.cap.mobile.R
import so.cap.mobile.designsystem.InkButton

enum class AddAction(@StringRes val label: Int, @DrawableRes val icon: Int) {
    Record(R.string.add_record, R.drawable.ic_radio_button_checked),
    UploadPhotos(R.string.add_upload_photos, R.drawable.ic_photo_library),
    UploadFiles(R.string.add_upload_files, R.drawable.ic_upload_file),
    ImportLoom(R.string.add_import_loom, R.drawable.ic_download),
    NewFolder(R.string.add_new_folder, R.drawable.ic_create_new_folder),
    OpenLink(R.string.add_open_link, R.drawable.ic_link),
}

@Composable
fun AddMenu(
    showsNewFolder: Boolean,
    onAction: (AddAction) -> Unit,
    modifier: Modifier = Modifier,
    prominent: Boolean = false,
) {
    var expanded by remember { mutableStateOf(false) }
    val label = stringResource(R.string.add_label)
    Box(modifier) {
        if (prominent) {
            InkButton(
                onClick = { expanded = true },
                modifier = Modifier.semantics { contentDescription = label },
            ) {
                Icon(painterResource(R.drawable.ic_add), contentDescription = null)
                Spacer(Modifier.width(8.dp))
                Text(stringResource(R.string.add_prominent))
            }
        } else {
            IconButton(onClick = { expanded = true }) {
                Icon(painterResource(R.drawable.ic_add), contentDescription = label)
            }
        }
        DropdownMenu(expanded = expanded, onDismissRequest = { expanded = false }) {
            AddAction.entries
                .filter { showsNewFolder || it != AddAction.NewFolder }
                .forEach { action ->
                    if (
                        action == AddAction.UploadPhotos ||
                            action == AddAction.NewFolder ||
                            action == AddAction.OpenLink
                    ) {
                        HorizontalDivider()
                    }
                    DropdownMenuItem(
                        text = { Text(stringResource(action.label)) },
                        onClick = {
                            expanded = false
                            onAction(action)
                        },
                        leadingIcon = {
                            Icon(painterResource(action.icon), contentDescription = null)
                        },
                    )
                }
        }
    }
}
