package so.cap.mobile.app

import android.graphics.Bitmap
import android.graphics.ImageDecoder
import android.graphics.Rect
import android.media.MediaMetadataRetriever
import android.util.LruCache
import android.util.Size
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import java.io.File
import java.io.IOException
import java.time.Instant
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import so.cap.kit.StudioProject

/** A Studio recording or a screenshot that is kept on this phone. */
@Immutable
data class PhoneItem(
    val id: String,
    val createdAt: Instant,
    val video: Video? = null,
    val screenshot: Screenshot? = null,
) {
    data class Video(val title: String, val durationSeconds: Double, val aspect: Float)

    data class Screenshot(val file: File, val statusBar: Int, val isUploaded: Boolean)

    internal val pictureKey: String
        get() = screenshot?.file?.path ?: id
}

/** What was made here and is still here, newest first. */
class OnThisPhone(
    private val projects: StudioProjects,
    private val screenshots: ScreenshotProjects,
    private val scope: CoroutineScope,
) {
    var items: List<PhoneItem> by mutableStateOf(emptyList())
        private set

    private val hidden = mutableSetOf<String>()
    private var waiting: Pair<PhoneItem, Job>? = null
    private val pictures = LruCache<String, Bitmap>(KEPT_PICTURES)
    private val decoding = Mutex()

    fun refresh(): Job = scope.launch {
        val all =
            withContext(Dispatchers.IO) {
                (projects.all().map { it.onPhone() } + screenshots.all().map { it.onPhone() })
                    .sortedByDescending { it.createdAt }
            }
        items = all.filterNot { it.id in hidden }
    }

    /** Keeps the list right while it is on screen: an upload can end at any time. */
    suspend fun follow(): Nothing = screenshots.changes.collect { refresh() }

    // There is no other copy, so the file only goes once the chance to undo has.
    fun delete(item: PhoneItem) {
        finish()
        hidden += item.id
        items = items.filterNot { it.id == item.id }
        waiting =
            item to
                scope.launch {
                    delay(CapDeletions.UNDO_WINDOW)
                    finish()
                }
    }

    fun undo(): Job? {
        val (item, countdown) = waiting ?: return null
        waiting = null
        countdown.cancel()
        hidden -= item.id
        return refresh()
    }

    fun finish(): Job? {
        val (item, countdown) = waiting ?: return null
        waiting = null
        return scope
            .launch(Dispatchers.IO) {
                if (item.screenshot != null) screenshots.delete(item.id)
                else projects.delete(item.id)
            }
            .also { countdown.cancel() }
    }

    fun knownPicture(item: PhoneItem): Bitmap? = pictures.get(item.pictureKey)

    suspend fun picture(item: PhoneItem): Bitmap? =
        pictures.get(item.pictureKey)
            ?: decoding.withLock {
                pictures.get(item.pictureKey)
                    ?: withContext(Dispatchers.IO) {
                            item.screenshot?.let(::decode)
                                ?: item.video?.let { frame(projects.screen(item.id), it) }
                        }
                        ?.also { pictures.put(item.pictureKey, it) }
            }

    // The top of a page says what it is; the status bar above it doesn't.
    private fun decode(screenshot: PhoneItem.Screenshot): Bitmap? =
        try {
            ImageDecoder.decodeBitmap(ImageDecoder.createSource(screenshot.file)) { decoder, info, _
                ->
                val size = sampled(info.size)
                val height = (size.width * 9 / 16).coerceAtMost(size.height)
                val bar = screenshot.statusBar * size.width / info.size.width
                val top = bar.coerceIn(0, size.height - height)
                decoder.setTargetSize(size.width, size.height)
                decoder.crop = Rect(0, top, size.width, top + height)
            }
        } catch (_: IOException) {
            null
        }

    private fun sampled(size: Size): Size {
        val sample = (size.width / PICTURE_WIDTH).coerceAtLeast(1)
        return Size(size.width / sample, (size.height / sample).coerceAtLeast(1))
    }

    private fun frame(file: File, video: PhoneItem.Video): Bitmap? {
        val retriever = MediaMetadataRetriever()
        return try {
            retriever.setDataSource(file.path)
            val at = minOf(1.0, video.durationSeconds / 2)
            retriever
                .getScaledFrameAtTime(
                    (at * MICROS).toLong(),
                    MediaMetadataRetriever.OPTION_CLOSEST_SYNC,
                    PICTURE_WIDTH,
                    (PICTURE_WIDTH / video.aspect).toInt().coerceAtLeast(1),
                )
                ?.let(::cropped)
        } catch (_: RuntimeException) {
            null
        } finally {
            retriever.release()
        }
    }

    private fun cropped(frame: Bitmap): Bitmap {
        val height = (frame.width * 9 / 16).coerceAtMost(frame.height)
        return Bitmap.createBitmap(frame, 0, (frame.height - height) / 2, frame.width, height)
    }

    private fun StudioProject.onPhone() =
        PhoneItem(
            id,
            Instant.ofEpochMilli(createdAt),
            video =
                PhoneItem.Video(
                    title,
                    timeline.outputDuration,
                    recording.screen.width.toFloat() / recording.screen.height,
                ),
        )

    private fun KeptScreenshot.onPhone() =
        PhoneItem(
            id,
            takenAt,
            screenshot =
                PhoneItem.Screenshot(
                    picture,
                    project.insets?.statusBar?.takeUnless { edited } ?: 0,
                    uploaded,
                ),
        )

    private companion object {
        const val KEPT_PICTURES = 24
        const val PICTURE_WIDTH = 640
        const val MICROS = 1_000_000
    }
}
