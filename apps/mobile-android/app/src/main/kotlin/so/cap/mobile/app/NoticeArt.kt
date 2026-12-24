package so.cap.mobile.app

import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.ImageDecoder
import android.media.MediaMetadataRetriever
import android.util.LruCache
import androidx.core.graphics.scale
import java.io.File
import java.io.IOException
import java.security.MessageDigest
import java.util.concurrent.Executors
import kotlin.coroutines.resume
import kotlin.coroutines.suspendCoroutine
import kotlin.math.max
import kotlin.math.min
import kotlin.math.roundToInt

class NoticeArt(private val directory: File) {
    private val recent = LruCache<String, Bitmap>(4)
    private val decoding by lazy { Executors.newSingleThreadExecutor() }

    fun of(key: String): Bitmap? =
        recent[key] ?: BitmapFactory.decodeFile(file(key).path)?.also { recent.put(key, it) }

    /** The picture for [key] once every segment handed over so far has been looked at. */
    suspend fun latest(key: String): Bitmap? = suspendCoroutine { waiting ->
        decoding.execute { waiting.resume(of(key)) }
    }

    fun saveImage(key: String, source: File) {
        val picture =
            try {
                ImageDecoder.decodeBitmap(ImageDecoder.createSource(source)) { decoder, info, _ ->
                    decoder.allocator = ImageDecoder.ALLOCATOR_SOFTWARE
                    val (width, height) = fitted(info.size.width, info.size.height)
                    decoder.setTargetSize(width, height)
                }
            } catch (_: IOException) {
                return
            }
        save(key, picture)
    }

    fun saveVideo(key: String, source: File) {
        frame(source)?.let { save(key, it) }
    }

    fun keepInitialization(key: String, initialization: File) {
        try {
            directory.mkdirs()
            initialization.copyTo(initialization(key), overwrite = true)
        } catch (_: IOException) {}
    }

    fun saveSegment(key: String, segment: File) {
        val clip = File(directory, "${file(key).name}.mp4")
        try {
            initialization(key).copyTo(clip, overwrite = true)
            clip.appendBytes(segment.readBytes())
        } catch (_: IOException) {
            clip.delete()
            return
        }
        decoding.execute {
            frame(clip)?.let { save(key, it) }
            clip.delete()
        }
    }

    fun share(key: String, with: String) {
        if (key == with) return
        try {
            file(key).copyTo(file(with), overwrite = true)
        } catch (_: IOException) {}
    }

    fun forget(key: String) {
        recent.remove(key)
        file(key).delete()
        initialization(key).delete()
    }

    fun clear() {
        recent.evictAll()
        directory.deleteRecursively()
    }

    private fun save(key: String, picture: Bitmap) {
        try {
            directory.mkdirs()
            file(key).outputStream().use { picture.compress(Bitmap.CompressFormat.JPEG, 86, it) }
        } catch (_: IOException) {
            return
        }
        recent.put(key, picture)
        directory
            .listFiles()
            ?.sortedByDescending { it.lastModified() }
            ?.drop(KEPT)
            ?.forEach { it.delete() }
    }

    private fun frame(video: File): Bitmap? {
        val retriever = MediaMetadataRetriever()
        return try {
            retriever.setDataSource(video.path)
            val whole = decodedFrame {
                retriever.getFrameAtTime(0, MediaMetadataRetriever.OPTION_CLOSEST_SYNC)
            }
            whole?.let {
                val (width, height) = fitted(it.width, it.height)
                it.scale(width, height)
            }
        } catch (_: RuntimeException) {
            null
        } finally {
            retriever.release()
        }
    }

    private fun initialization(key: String) = File(directory, "${file(key).name}.init")

    private fun file(key: String): File {
        val digest = MessageDigest.getInstance("SHA-256").digest(key.toByteArray())
        return File(
            directory,
            digest.joinToString("", limit = 16, truncated = "") { "%02x".format(it) },
        )
    }

    companion object {
        private const val KEPT = 12
        private const val LONGEST = 1280

        internal fun fitted(width: Int, height: Int): Pair<Int, Int> {
            val scale = min(1.0, LONGEST.toDouble() / max(width, height))
            return max(1, (width * scale).roundToInt()) to max(1, (height * scale).roundToInt())
        }
    }
}
