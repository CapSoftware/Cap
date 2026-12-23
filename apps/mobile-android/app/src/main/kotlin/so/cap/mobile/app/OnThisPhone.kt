package so.cap.mobile.app

import android.graphics.Bitmap
import android.media.MediaMetadataRetriever
import android.util.LruCache
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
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

/** A recording that has no link yet: it is only on this phone. */
@Immutable
data class PhoneRecording(
    val id: String,
    val title: String,
    val createdAt: Instant,
    val durationSeconds: Double,
    val aspect: Float,
)

/** What was made here and hasn't been shared, newest first. */
class OnThisPhone(private val projects: StudioProjects, private val scope: CoroutineScope) {
    var recordings: List<PhoneRecording> by mutableStateOf(emptyList())
        private set

    private val hidden = mutableSetOf<String>()
    private var waiting: Pair<String, Job>? = null
    private val pictures = LruCache<String, Bitmap>(KEPT_PICTURES)
    private val decoding = Mutex()

    fun refresh(): Job = scope.launch {
        val all = withContext(Dispatchers.IO) { projects.all().map { it.onPhone() } }
        recordings = all.filterNot { it.id in hidden }
    }

    // There is no other copy, so the file only goes once the chance to undo has.
    fun delete(id: String) {
        finish()
        hidden += id
        recordings = recordings.filterNot { it.id == id }
        waiting =
            id to
                scope.launch {
                    delay(CapDeletions.UNDO_WINDOW)
                    finish()
                }
    }

    fun undo(): Job? {
        val (id, countdown) = waiting ?: return null
        waiting = null
        countdown.cancel()
        hidden -= id
        return refresh()
    }

    fun finish(): Job? {
        val (id, countdown) = waiting ?: return null
        waiting = null
        return scope.launch(Dispatchers.IO) { projects.delete(id) }.also { countdown.cancel() }
    }

    fun knownPicture(id: String): Bitmap? = pictures.get(id)

    suspend fun picture(recording: PhoneRecording): Bitmap? =
        pictures.get(recording.id)
            ?: decoding.withLock {
                pictures.get(recording.id)
                    ?: withContext(Dispatchers.IO) { decode(recording) }
                        ?.also { pictures.put(recording.id, it) }
            }

    private fun decode(recording: PhoneRecording): Bitmap? {
        val retriever = MediaMetadataRetriever()
        return try {
            retriever.setDataSource(projects.screen(recording.id).path)
            val at = minOf(1.0, recording.durationSeconds / 2)
            retriever
                .getScaledFrameAtTime(
                    (at * MICROS).toLong(),
                    MediaMetadataRetriever.OPTION_CLOSEST_SYNC,
                    PICTURE_WIDTH,
                    (PICTURE_WIDTH / recording.aspect).toInt().coerceAtLeast(1),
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
        PhoneRecording(
            id,
            title,
            Instant.ofEpochMilli(createdAt),
            timeline.outputDuration,
            recording.screen.width.toFloat() / recording.screen.height,
        )

    private companion object {
        const val KEPT_PICTURES = 24
        const val PICTURE_WIDTH = 640
        const val MICROS = 1_000_000
    }
}
