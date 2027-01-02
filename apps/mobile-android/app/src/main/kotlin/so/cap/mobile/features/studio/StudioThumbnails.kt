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
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.flow
import kotlinx.coroutines.flow.flowOn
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

    /** The keyframe near [source] straight away, then the frame itself. */
    fun at(source: Double): Flow<ImageBitmap> = flow {
        val micros = (source * 1_000_000).roundToLong()
        val known = frames.get(micros)
        if (known != null) {
            emit(known)
            return@flow
        }
        read(micros, MediaMetadataRetriever.OPTION_CLOSEST_SYNC)?.let { emit(it) }
        read(micros, MediaMetadataRetriever.OPTION_CLOSEST)?.let {
            frames.put(micros, it)
            emit(it)
        }
    }
        .flowOn(Dispatchers.IO)

    private suspend fun read(micros: Long, option: Int): ImageBitmap? = reading.withLock {
        open()?.getScaledFrameAtTime(micros, option, LONG_EDGE, LONG_EDGE)?.asImageBitmap()
    }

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
