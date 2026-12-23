package so.cap.mobile.services.capture

import android.content.ClipData
import android.content.ClipboardManager
import android.content.ContentValues
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Environment
import android.provider.MediaStore
import androidx.core.content.FileProvider
import java.io.File
import java.io.IOException
import so.cap.mobile.R

/** Handing a picture to the rest of the phone. */
object PictureOutput {
    private const val PNG = "image/png"

    /** [file] has to be under the cache's exports folder, the only one other apps may read. */
    fun uri(context: Context, file: File): Uri =
        FileProvider.getUriForFile(context, context.packageName + ".files", file)

    fun copy(context: Context, uri: Uri) {
        context
            .getSystemService(ClipboardManager::class.java)
            .setPrimaryClip(
                ClipData.newUri(
                    context.contentResolver,
                    context.getString(R.string.screenshot_title),
                    uri,
                )
            )
    }

    fun shareSheet(uri: Uri): Intent =
        Intent.createChooser(
                Intent(Intent.ACTION_SEND)
                    .setType(PNG)
                    .putExtra(Intent.EXTRA_STREAM, uri)
                    .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
                    .apply { clipData = ClipData.newRawUri(null, uri) },
                null,
            )
            .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_GRANT_READ_URI_PERMISSION)

    fun save(context: Context, file: File): Boolean {
        val resolver = context.contentResolver
        val values =
            ContentValues().apply {
                put(MediaStore.Images.Media.DISPLAY_NAME, file.name)
                put(MediaStore.Images.Media.MIME_TYPE, PNG)
                put(MediaStore.Images.Media.RELATIVE_PATH, Environment.DIRECTORY_PICTURES + "/Cap")
                put(MediaStore.Images.Media.IS_PENDING, 1)
            }
        val uri =
            resolver.insert(
                MediaStore.Images.Media.getContentUri(MediaStore.VOLUME_EXTERNAL_PRIMARY),
                values,
            ) ?: return false
        return try {
            resolver.openOutputStream(uri)?.use { output ->
                file.inputStream().use { it.copyTo(output) }
            } ?: throw IOException("No output stream")
            resolver.update(
                uri,
                ContentValues().apply { put(MediaStore.Images.Media.IS_PENDING, 0) },
                null,
                null,
            )
            true
        } catch (_: IOException) {
            resolver.delete(uri, null, null)
            false
        }
    }
}
