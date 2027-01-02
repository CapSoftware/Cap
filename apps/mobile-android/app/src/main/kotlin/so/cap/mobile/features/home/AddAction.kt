package so.cap.mobile.features.home

import androidx.annotation.DrawableRes
import androidx.annotation.StringRes
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapIcons

enum class AddAction(@StringRes val label: Int, @DrawableRes val icon: Int) {
    Record(R.string.add_record, CapIcons.Record),
    UploadPhotos(R.string.add_upload_photos, CapIcons.Film),
    UploadFiles(R.string.add_upload_files, CapIcons.Upload),
    ImportLoom(R.string.add_import_loom, CapIcons.Import),
    NewFolder(R.string.add_new_folder, CapIcons.FolderAdd),
    OpenLink(R.string.add_open_link, CapIcons.Link),
}
