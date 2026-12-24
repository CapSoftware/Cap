package so.cap.mobile.features.screenshot

import android.content.ClipData
import android.content.ClipboardManager
import android.content.ContentValues
import android.content.Context
import android.content.Intent
import android.content.res.Resources
import android.net.Uri
import android.os.Build
import android.os.Environment
import android.provider.MediaStore
import androidx.core.content.FileProvider
import java.io.File
import java.io.IOException
import java.time.Instant
import java.time.LocalDateTime
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.time.format.FormatStyle
import java.util.Locale
import so.cap.mobile.R
import so.cap.mobile.app.ToastCenter
import so.cap.mobile.designsystem.CapIcons

internal fun File.shared(context: Context): Uri =
    FileProvider.getUriForFile(context, context.packageName + ".files", this)

private val File.imageType: String
    get() = ImageFormat.entries.first { it.file == name }.type

internal fun copyImage(context: Context, file: File) =
    context
        .getSystemService(ClipboardManager::class.java)
        .setPrimaryClip(
            ClipData.newUri(
                context.contentResolver,
                context.getString(R.string.screenshot_title),
                file.shared(context),
            )
        )

internal fun copyImage(context: Context, file: File, toasts: ToastCenter) {
    copyImage(context, file)
    if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU)
        toasts.show(context.getString(R.string.screenshot_copied), CapIcons.Copy)
}

internal fun shareImage(context: Context, file: File) =
    context.startActivity(shareSheet(context, file))

internal fun shareSheet(context: Context, file: File): Intent {
    val uri = file.shared(context)
    return Intent.createChooser(
            Intent(Intent.ACTION_SEND)
                .setType(file.imageType)
                .putExtra(Intent.EXTRA_STREAM, uri)
                .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
                .apply { clipData = ClipData.newRawUri(null, uri) },
            null,
        )
        .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
}

/** Android gives up on a folder with 32 pictures of the same name, so this one says when. */
private val File.savedName: String
    get() = "${nameWithoutExtension}_${SAVED_AT.format(LocalDateTime.now())}.$extension"

private val SAVED_AT = DateTimeFormatter.ofPattern("yyyyMMdd-HHmmss", Locale.ROOT)

internal fun saveImage(context: Context, file: File): Boolean {
    val resolver = context.contentResolver
    val values =
        ContentValues().apply {
            put(MediaStore.Images.Media.DISPLAY_NAME, file.savedName)
            put(MediaStore.Images.Media.MIME_TYPE, file.imageType)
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

/** What a screenshot is called once it leaves the phone, in the way recordings are. */
internal fun Resources.takenTitle(takenAt: Instant): String =
    getString(
        R.string.screenshot_taken_title,
        DateTimeFormatter.ofLocalizedDateTime(FormatStyle.MEDIUM, FormatStyle.SHORT)
            .withZone(ZoneId.systemDefault())
            .format(takenAt),
    )
