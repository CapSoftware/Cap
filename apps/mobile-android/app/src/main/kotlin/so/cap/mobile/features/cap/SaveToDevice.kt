package so.cap.mobile.features.cap

import android.content.ContentValues
import android.content.Context
import android.graphics.BitmapFactory
import android.net.Uri
import android.os.Environment
import android.provider.MediaStore
import coil3.ImageLoader
import java.io.File
import java.io.IOException
import java.util.UUID
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.runInterruptible
import okhttp3.OkHttpClient
import okhttp3.Request
import so.cap.kit.CapSummary
import so.cap.mobile.R

class DeviceVideos(private val context: Context) {
    val scratch: File
        get() = context.cacheDir

    val savedMessage: String
        get() = context.getString(R.string.cap_saved_to_phone)

    suspend fun add(file: File, displayName: String) =
        context.addMedia(
            MediaStore.Video.Media.getContentUri(MediaStore.VOLUME_EXTERNAL_PRIMARY),
            "${Environment.DIRECTORY_MOVIES}/Cap",
            displayName,
            videoMimeType(file.name),
            file,
        )
}

class DevicePictures(private val context: Context, private val images: ImageLoader) {
    val savedMessage: String
        get() = context.getString(R.string.cap_saved_to_phone)

    suspend fun add(cap: CapSummary, url: String) {
        val original =
            images.original(context, url, cap.pictureKey)
                ?: throw IOException("The picture couldn't be loaded")
        original.use {
            val file = it.data.toFile()
            val type =
                BitmapFactory.Options()
                    .apply { inJustDecodeBounds = true }
                    .also { size -> BitmapFactory.decodeFile(file.path, size) }
                    .outMimeType ?: throw IOException("The file isn't a picture")
            context.addMedia(
                MediaStore.Images.Media.getContentUri(MediaStore.VOLUME_EXTERNAL_PRIMARY),
                "${Environment.DIRECTORY_PICTURES}/Cap",
                "${cap.title.trim().ifEmpty { "Cap" }}.${pictureExtension(type)}",
                type,
                file,
            )
        }
    }
}

private suspend fun Context.addMedia(
    collection: Uri,
    folder: String,
    name: String,
    type: String,
    file: File,
) =
    runInterruptible(Dispatchers.IO) {
        val pending =
            ContentValues().apply {
                put(MediaStore.MediaColumns.DISPLAY_NAME, name)
                put(MediaStore.MediaColumns.MIME_TYPE, type)
                put(MediaStore.MediaColumns.RELATIVE_PATH, folder)
                put(MediaStore.MediaColumns.IS_PENDING, 1)
            }
        val resolver = contentResolver
        val uri =
            resolver.insert(collection, pending)
                ?: throw IOException("The media library refused the file")
        try {
            val output =
                resolver.openOutputStream(uri)
                    ?: throw IOException("The media library gave no place to write")
            output.use { file.inputStream().use { input -> input.copyTo(it) } }
            val done = ContentValues().apply { put(MediaStore.MediaColumns.IS_PENDING, 0) }
            resolver.update(uri, done, null, null)
        } catch (failure: IOException) {
            resolver.delete(uri, null, null)
            throw failure
        }
    }

internal fun pictureExtension(type: String): String =
    when (type) {
        "image/png" -> "png"
        "image/webp" -> "webp"
        else -> "jpg"
    }

internal suspend fun OkHttpClient.downloadVideo(
    url: String,
    fileName: String,
    directory: File,
    onProgress: (Float) -> Unit = {},
): File {
    val file = File(directory, "${UUID.randomUUID()}.${videoExtension(fileName)}")
    try {
        runInterruptible(Dispatchers.IO) {
            newCall(Request.Builder().url(url).build()).execute().use { response ->
                if (!response.isSuccessful) throw IOException("HTTP ${response.code}")
                val total = response.body.contentLength()
                file.outputStream().use { output ->
                    val input = response.body.byteStream()
                    val buffer = ByteArray(BUFFER_BYTES)
                    var written = 0L
                    var shown = 0
                    while (true) {
                        val read = input.read(buffer)
                        if (read < 0) break
                        output.write(buffer, 0, read)
                        written += read
                        val percent = if (total > 0) (written * 100 / total).toInt() else 0
                        if (percent > shown) {
                            shown = percent
                            onProgress(percent / 100f)
                        }
                    }
                }
            }
        }
        return file
    } catch (failure: Throwable) {
        file.delete()
        throw failure
    }
}

internal fun videoExtension(fileName: String): String =
    fileName.substringAfterLast('.', "").lowercase().takeIf { it in VIDEO_EXTENSIONS } ?: "mp4"

internal fun videoDisplayName(fileName: String): String {
    val base = File(fileName).nameWithoutExtension.trim().ifEmpty { "Cap" }
    return "$base.${videoExtension(fileName)}"
}

private fun videoMimeType(fileName: String): String =
    if (videoExtension(fileName) == "mov") "video/quicktime" else "video/mp4"

private const val BUFFER_BYTES = 64 * 1024

private val VIDEO_EXTENSIONS = setOf("mp4", "mov", "m4v")
