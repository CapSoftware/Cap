package so.cap.mobile.app

import android.graphics.Bitmap
import android.net.Uri
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.core.net.toUri
import java.io.File
import java.lang.ref.WeakReference
import java.time.Instant
import java.util.concurrent.ConcurrentHashMap
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import so.cap.kit.PendingUploads
import so.cap.kit.PlaybackKind
import so.cap.kit.RecordingUploads
import so.cap.kit.UnsentRecording

/** A Cap that is on its way from this phone. It has no [capId] until the server has made one. */
@Immutable
data class OutgoingCap(
    val id: String,
    val userId: String,
    val capId: String?,
    val folderId: String?,
    val title: String,
    val createdAt: Instant,
    val durationSeconds: Double?,
    val fraction: Double,
    /** There is no network to send it over. */
    val isWaiting: Boolean,
    val failure: String?,
)

/** A video on this phone, as the player takes it. */
@Immutable data class OutgoingFilm(val uri: Uri, val kind: PlaybackKind)

/** What was made here and is not all on the server yet. This phone can show it and play it. */
class OutgoingCaps(
    private val recordings: RecordingUploads,
    private val imports: PendingUploads,
    private val jobs: () -> List<UploadJob>,
    private val art: NoticeArt,
    online: Flow<Boolean>,
    scope: CoroutineScope,
) {
    private val tiles = ConcurrentHashMap<String, WeakReference<Bitmap>>()
    private var unsent: List<UnsentRecording> by mutableStateOf(emptyList())

    var isOffline: Boolean by mutableStateOf(false)
        private set

    init {
        scope.launch { recordings.unsent.collect { unsent = it } }
        scope.launch { online.collect { isOffline = !it } }
    }

    val items: List<OutgoingCap>
        get() = unsent.map { it.outgoing() }

    /** What is behind [capId], while the server doesn't have all of it. */
    fun of(capId: String): OutgoingCap? =
        unsent.firstOrNull { it.job.capId == capId }?.outgoing()
            ?: jobs().firstOrNull { it.capId == capId && it.isActive }?.outgoing(capId)

    /**
     * A frame of it, for the time before the server has made one. [id] is the recording's own, or
     * its Cap's. It has the shape of a tile, or the [whole] picture's own.
     */
    suspend fun picture(id: String, whole: Boolean = false): Bitmap? =
        withContext(Dispatchers.IO) {
                val video =
                    jobOf(id)?.let(recordings::picture)
                        ?: importOf(id)?.takeUnless { it.isImage }?.file?.let { File(it.path) }
                video?.let { videoFrame(it, atSeconds = 0.0, PICTURE_WIDTH, whole) }
                    ?: art.of(id)
                    ?: importOf(id)
                        ?.takeIf { it.isImage }
                        ?.file
                        ?.let {
                            art.saveImage(id, File(it.path))
                            art.of(id)
                        }
            }
            ?.also { if (!whole) tiles[id] = WeakReference(it) }

    /** The [picture] a tile is showing right now, for the page that grows out of it. */
    fun tile(id: String): Bitmap? = tiles[id]?.get()

    /** The whole of it, for as long as every part is still here. */
    suspend fun film(id: String): OutgoingFilm? =
        withContext(Dispatchers.IO) {
            val job = jobOf(id)
            if (job != null) {
                recordings.film(job)?.let { OutgoingFilm(it.toUri(), PlaybackKind.HLS) }
            } else {
                importOf(id)
                    ?.takeUnless { it.isImage }
                    ?.file
                    ?.let { File(it.path) }
                    ?.takeIf { it.isFile }
                    ?.let { OutgoingFilm(it.toUri(), PlaybackKind.MP4) }
            }
        }

    private fun jobOf(id: String): String? =
        recordings.jobs.firstOrNull { it.id == id || it.capId == id }?.id

    private fun importOf(id: String) = imports.of(id) ?: imports.ofCap(id)

    private fun UploadJob.outgoing(capId: String): OutgoingCap? {
        val record = importOf(capId) ?: return null
        return OutgoingCap(
            id = capId,
            userId = record.userId,
            capId = capId,
            folderId = record.folderId,
            title = fileName,
            createdAt = record.createdAt,
            durationSeconds = record.file?.durationSeconds,
            fraction = fraction,
            isWaiting = isOffline || isHeldUp,
            failure = null,
        )
    }

    private fun UnsentRecording.outgoing() =
        OutgoingCap(
            id = job.id,
            userId = job.userId,
            capId = job.capId,
            folderId = job.folderId,
            title = job.title,
            createdAt = job.createdAt,
            durationSeconds = job.durationSeconds,
            fraction =
                if (job.totalBytes > 0) job.uploadedBytes.toDouble() / job.totalBytes else 0.0,
            isWaiting = job.failure == null && (isOffline || waitingForNetwork),
            failure = job.failure,
        )

    companion object {
        internal const val PICTURE_WIDTH = 1080
    }
}
