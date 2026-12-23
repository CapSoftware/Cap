package so.cap.mobile.features.cap

import android.content.ContentValues
import android.content.Context
import android.os.Environment
import android.provider.MediaStore
import java.io.File
import java.io.IOException
import java.util.UUID
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.runInterruptible
import okhttp3.OkHttpClient
import okhttp3.Request

class DeviceVideos(private val context: Context) {
    val scratch: File
        get() = context.cacheDir

    suspend fun add(file: File, displayName: String) =
        runInterruptible(Dispatchers.IO) {
            val resolver = context.contentResolver
            val pending =
                ContentValues().apply {
                    put(MediaStore.Video.Media.DISPLAY_NAME, displayName)
                    put(MediaStore.Video.Media.MIME_TYPE, videoMimeType(file.name))
                    put(
                        MediaStore.Video.Media.RELATIVE_PATH,
                        "${Environment.DIRECTORY_MOVIES}/Cap",
                    )
                    put(MediaStore.Video.Media.IS_PENDING, 1)
                }
            val collection =
                MediaStore.Video.Media.getContentUri(MediaStore.VOLUME_EXTERNAL_PRIMARY)
            val uri =
                resolver.insert(collection, pending)
                    ?: throw IOException("The video library refused the video")
            try {
                val output =
                    resolver.openOutputStream(uri)
                        ?: throw IOException("The video library gave no place to write")
                output.use { file.inputStream().use { input -> input.copyTo(it) } }
                val done = ContentValues().apply { put(MediaStore.Video.Media.IS_PENDING, 0) }
                resolver.update(uri, done, null, null)
            } catch (failure: IOException) {
                resolver.delete(uri, null, null)
                throw failure
            }
        }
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
