package so.cap.mobile.services

import android.content.ContentValues
import android.content.Context
import android.net.Uri
import android.os.Environment
import android.os.ParcelFileDescriptor
import android.provider.MediaStore
import java.io.File
import java.io.FileInputStream
import java.io.FileOutputStream
import java.io.IOException
import so.cap.media.TrackFile

/** Puts a video in the phone's Movies folder. It only shows up there once all of it is written. */
internal fun saveInMovies(
    context: Context,
    name: String,
    write: (ParcelFileDescriptor) -> Unit,
): Uri? {
    val resolver = context.contentResolver
    val values =
        ContentValues().apply {
            put(MediaStore.Video.Media.DISPLAY_NAME, name)
            put(MediaStore.Video.Media.MIME_TYPE, "video/mp4")
            put(MediaStore.Video.Media.RELATIVE_PATH, Environment.DIRECTORY_MOVIES + "/Cap")
            put(MediaStore.Video.Media.IS_PENDING, 1)
        }
    val uri =
        resolver.insert(
            MediaStore.Video.Media.getContentUri(MediaStore.VOLUME_EXTERNAL_PRIMARY),
            values,
        ) ?: return null
    return try {
        resolver.openFileDescriptor(uri, "rw")?.use(write) ?: throw IOException("No file for $uri")
        resolver.update(
            uri,
            ContentValues().apply { put(MediaStore.Video.Media.IS_PENDING, 0) },
            null,
            null,
        )
        uri
    } catch (_: IOException) {
        resolver.delete(uri, null, null)
        null
    }
}

/**
 * Joins the pieces a recording uploads in, straight into Movies, so a long one never needs room for
 * two copies.
 */
internal fun saveRecordingInMovies(
    context: Context,
    title: String,
    tracks: List<List<File>>,
): Uri? {
    if (tracks.isEmpty()) return null
    return saveInMovies(context, "$title.mp4") { file ->
        TrackFile.join(
            tracks,
            FileInputStream(file.fileDescriptor).channel,
            FileOutputStream(file.fileDescriptor).channel,
        )
    }
}
