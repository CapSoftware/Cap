package so.cap.mobile.features.studio

import android.media.MediaMetadataRetriever
import android.util.LruCache
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import java.io.File
import kotlin.math.roundToLong
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.awaitCancellation
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext

/** Small frames of the recording at moments that matter, such as the middle of a zoom. */
class StudioThumbnails(private val screen: File, scope: CoroutineScope) {
    private val frames = LruCache<Long, ImageBitmap>(COUNT)
    private val reading = Mutex()
    private var retriever: MediaMetadataRetriever? = null
    private var broken = false

    init {
        scope.launch {
            try {
                awaitCancellation()
            } finally {
                withContext(NonCancellable + Dispatchers.IO) {
                    reading.withLock {
                        broken = true
                        retriever?.release()
                    }
                }
            }
        }
    }

    suspend fun at(source: Double): ImageBitmap? {
        val micros = (source * 1_000_000).roundToLong()
        frames.get(micros)?.let {
            return it
        }
        return withContext(Dispatchers.IO) {
            reading.withLock { open()?.read(micros) }?.also { frames.put(micros, it) }
        }
    }

    private fun MediaMetadataRetriever.read(micros: Long): ImageBitmap? =
        getScaledFrameAtTime(
                micros,
                MediaMetadataRetriever.OPTION_CLOSEST,
                LONG_EDGE,
                LONG_EDGE,
            )
            ?.asImageBitmap()

    private fun open(): MediaMetadataRetriever? {
        if (broken) return null
        retriever?.let {
            return it
        }
        val next = MediaMetadataRetriever()
        return try {
            next.setDataSource(screen.path)
            next.also { retriever = it }
        } catch (_: RuntimeException) {
            broken = true
            next.release()
            null
        }
    }

    private companion object {
        const val COUNT = 32
        const val LONG_EDGE = 480
    }
}
