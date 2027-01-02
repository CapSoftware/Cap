package so.cap.mobile.app

import android.content.ContentResolver
import android.content.Context
import android.graphics.Bitmap
import android.graphics.ImageDecoder
import android.media.MediaMetadataRetriever
import android.net.Uri
import android.os.storage.StorageManager
import android.provider.OpenableColumns
import android.webkit.MimeTypeMap
import java.io.File
import java.io.IOException
import java.util.UUID
import kotlin.math.max
import kotlin.math.min
import kotlin.math.roundToInt
import kotlin.math.sqrt
import so.cap.kit.StagedFile

open class UploadPreparationException(message: String) : Exception(message) {
    companion object {
        const val UNSUPPORTED = "That file isn't a video or photo Cap can upload."
        const val UNREADABLE = "That file couldn't be read. Try another one."
        const val EMPTY = "That file is empty."
    }
}

/** The phone is too full for Cap to keep a copy of [bytes] until it has been sent. */
class NotEnoughRoomException(val bytes: Long) : UploadPreparationException("No room for $bytes")

fun uploadFileName(suggested: String?, extension: String, fallback: String): String {
    val base = suggested.orEmpty().trim()
    return "${if (base.isEmpty()) fallback else base.take(120)}.$extension"
}

fun <T> readPicked(read: () -> T): T =
    try {
        read()
    } catch (_: SecurityException) {
        throw UploadPreparationException(UploadPreparationException.UNREADABLE)
    } catch (_: IllegalArgumentException) {
        throw UploadPreparationException(UploadPreparationException.UNREADABLE)
    }

fun displayName(resolver: ContentResolver, uri: Uri): String? =
    if (uri.scheme == ContentResolver.SCHEME_FILE) {
        uri.lastPathSegment?.substringBeforeLast('.')
    } else {
        resolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use {
            if (it.moveToFirst()) it.getString(0)?.substringBeforeLast('.') else null
        }
    }

fun pickedType(resolver: ContentResolver, uri: Uri): String =
    resolver.getType(uri)
        ?: MimeTypeMap.getSingleton()
            .getMimeTypeFromExtension(MimeTypeMap.getFileExtensionFromUrl(uri.toString()))
            .orEmpty()

private fun pickedSize(resolver: ContentResolver, uri: Uri): Long? =
    if (uri.scheme == ContentResolver.SCHEME_FILE) {
        uri.path?.let { File(it).length() }
    } else {
        resolver.query(uri, arrayOf(OpenableColumns.SIZE), null, null, null)?.use {
            if (it.moveToFirst() && !it.isNull(0)) it.getLong(0) else null
        }
    }

class MediaProbe(context: Context, private val staging: File) {
    private val resolver = context.contentResolver
    private val storage = context.getSystemService(StorageManager::class.java)

    fun prepare(uri: Uri, title: String? = null): StagedFile = readPicked {
        val type = pickedType(resolver, uri)
        val name = title ?: displayName(resolver, uri)
        when {
            type.startsWith("image/") -> prepareImage(uri, name)
            type.startsWith("video/") -> prepareVideo(uri, name, type)
            else -> throw UploadPreparationException(UploadPreparationException.UNSUPPORTED)
        }
    }

    private fun stagingFile(extension: String): File {
        staging.mkdirs()
        return File(staging, "${UUID.randomUUID()}.$extension")
    }

    private fun prepareImage(uri: Uri, name: String?): StagedFile {
        val image =
            try {
                ImageDecoder.decodeBitmap(ImageDecoder.createSource(resolver, uri)) {
                    decoder,
                    info,
                    _ ->
                    decoder.allocator = ImageDecoder.ALLOCATOR_SOFTWARE
                    val scale = imageScale(info.size.width, info.size.height)
                    if (scale < 1.0) {
                        decoder.setTargetSize(
                            max(1, (info.size.width * scale).roundToInt()),
                            max(1, (info.size.height * scale).roundToInt()),
                        )
                    }
                }
            } catch (_: IOException) {
                throw UploadPreparationException(UploadPreparationException.UNREADABLE)
            }
        val destination = stagingFile("jpg")
        try {
            destination.outputStream().use { image.compress(Bitmap.CompressFormat.JPEG, 90, it) }
        } catch (_: IOException) {
            destination.delete()
            throw UploadPreparationException(UploadPreparationException.UNREADABLE)
        } finally {
            image.recycle()
        }
        return StagedFile(
            path = destination.path,
            fileName = uploadFileName(name, "jpg", fallback = "Photo"),
            contentType = "image/jpeg",
            size = destination.length(),
        )
    }

    private fun prepareVideo(uri: Uri, name: String?, type: String): StagedFile {
        val extension = MimeTypeMap.getSingleton().getExtensionFromMimeType(type) ?: "mp4"
        val destination = stagingFile(extension)
        val bytes = pickedSize(resolver, uri)
        if (bytes != null && bytes > room() - SPARE_ROOM) throw NotEnoughRoomException(bytes)
        try {
            // Android clears old caches of other apps for this, which a plain write doesn't ask
            // for.
            if (bytes != null) storage.allocateBytes(storage.getUuidForPath(staging), bytes)
            val input =
                resolver.openInputStream(uri)
                    ?: throw UploadPreparationException(UploadPreparationException.UNREADABLE)
            input.use { source -> destination.outputStream().use { source.copyTo(it) } }
        } catch (_: IOException) {
            val copied = destination.length()
            destination.delete()
            if (room() - copied < SPARE_ROOM) throw NotEnoughRoomException(bytes ?: copied)
            throw UploadPreparationException(UploadPreparationException.UNREADABLE)
        }
        return probe(destination, uploadFileName(name, extension, fallback = "Video"), type)
    }

    private fun room(): Long =
        try {
            storage.getAllocatableBytes(storage.getUuidForPath(staging))
        } catch (_: IOException) {
            0
        }

    private fun probe(file: File, fileName: String, type: String): StagedFile {
        val retriever = MediaMetadataRetriever()
        try {
            retriever.setDataSource(file.path)
            val durationMillis =
                retriever
                    .extractMetadata(MediaMetadataRetriever.METADATA_KEY_DURATION)
                    ?.toLongOrNull()
            val rawWidth =
                retriever
                    .extractMetadata(MediaMetadataRetriever.METADATA_KEY_VIDEO_WIDTH)
                    ?.toIntOrNull()
            val rawHeight =
                retriever
                    .extractMetadata(MediaMetadataRetriever.METADATA_KEY_VIDEO_HEIGHT)
                    ?.toIntOrNull()
            val rotation =
                retriever
                    .extractMetadata(MediaMetadataRetriever.METADATA_KEY_VIDEO_ROTATION)
                    ?.toIntOrNull()
            val frames =
                retriever
                    .extractMetadata(MediaMetadataRetriever.METADATA_KEY_VIDEO_FRAME_COUNT)
                    ?.toLongOrNull()
            if (durationMillis == null && rawWidth == null) {
                file.delete()
                throw UploadPreparationException(UploadPreparationException.UNREADABLE)
            }
            val turned = rotation == 90 || rotation == 270
            val seconds = durationMillis?.let { it / 1000.0 }
            return StagedFile(
                path = file.path,
                fileName = fileName,
                contentType = type,
                size = file.length(),
                durationSeconds = seconds,
                width = if (turned) rawHeight else rawWidth,
                height = if (turned) rawWidth else rawHeight,
                fps =
                    if (frames != null && frames > 0 && seconds != null && seconds > 0) {
                        frames / seconds
                    } else {
                        null
                    },
            )
        } catch (_: RuntimeException) {
            file.delete()
            throw UploadPreparationException(UploadPreparationException.UNREADABLE)
        } finally {
            retriever.release()
        }
    }

    companion object {
        const val SCREENSHOT_PIXEL_LIMIT = 4096
        private const val SPARE_ROOM = 100L * 1024 * 1024
        private const val LONG_PAGE = 2.6
        private const val MOST_PIXELS = 40_000_000.0

        // A long page keeps its width. Scaled to the usual limit on its longest side it could not
        // be read.
        fun imageScale(width: Int, height: Int): Double {
            val limit = SCREENSHOT_PIXEL_LIMIT.toDouble()
            val long = height > limit && height > width * LONG_PAGE
            val side = limit / if (long) width else max(width, height)
            return min(1.0, min(side, sqrt(MOST_PIXELS / width / height)))
        }
    }
}
