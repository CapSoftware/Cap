package so.cap.mobile.features.edit

import android.media.MediaDataSource
import android.media.MediaMetadataRetriever
import androidx.compose.foundation.Canvas
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.drawscope.clipRect
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import androidx.core.net.toUri
import java.io.IOException
import kotlin.math.abs
import kotlin.math.ceil
import kotlin.math.floor
import kotlin.math.roundToInt
import kotlin.math.roundToLong
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import okhttp3.OkHttpClient
import okhttp3.Request
import so.cap.kit.TrimTrack

class Filmstrip(
    private val client: OkHttpClient,
    private val url: String,
    private val duration: Double,
    private val sizePx: Int,
    private val scope: CoroutineScope,
) {
    var thumbnails: List<ImageBitmap> by mutableStateOf(emptyList())
        private set

    private val detail = mutableStateMapOf<Int, ImageBitmap>()
    private var detailJob: Job? = null

    init {
        if (duration > 0) {
            scope.launch {
                val images = arrayOfNulls<ImageBitmap>(COUNT)
                frames((0 until COUNT).map { (it + 0.5) / COUNT * duration }) { index, image ->
                    images[index] = image
                    thumbnails = filled(images)
                }
            }
        }
    }

    fun thumbnail(source: Double, detailed: Boolean): ImageBitmap? {
        if (thumbnails.isEmpty() || duration <= 0) return null
        val fraction = source / duration
        if (detailed)
            detail[(fraction * DETAIL_COUNT).toInt()]?.let {
                return it
            }
        return thumbnails[(fraction * thumbnails.size).toInt().coerceIn(0, thumbnails.lastIndex)]
    }

    fun loadDetail(around: Double) {
        if (duration <= 0) return
        val step = duration / DETAIL_COUNT
        val centre = (around / step).toInt()
        val wanted =
            (maxOf(0, centre - COUNT)..minOf(DETAIL_COUNT - 1, centre + COUNT))
                .filter { it !in detail }
                .sortedBy { abs(it - centre) }
        if (wanted.isEmpty()) return
        detailJob?.cancel()
        detailJob = scope.launch {
            frames(wanted.map { (it + 0.5) * step }) { index, image ->
                detail[wanted[index]] = image
            }
        }
    }

    fun cancelDetail() {
        detailJob?.cancel()
        detailJob = null
    }

    private suspend fun frames(times: List<Double>, onFrame: (Int, ImageBitmap) -> Unit) {
        withContext(Dispatchers.IO) {
            val retriever = MediaMetadataRetriever()
            try {
                if (url.startsWith("file:")) retriever.setDataSource(url.toUri().path)
                else retriever.setDataSource(HttpMediaSource(client, url))
                times.forEachIndexed { index, time ->
                    ensureActive()
                    val frame =
                        retriever.getScaledFrameAtTime(
                            (time * 1_000_000).roundToLong(),
                            MediaMetadataRetriever.OPTION_CLOSEST_SYNC,
                            sizePx,
                            sizePx,
                        ) ?: return@forEachIndexed
                    val image = frame.asImageBitmap()
                    withContext(Dispatchers.Main) { onFrame(index, image) }
                }
            } catch (_: RuntimeException) {
                // API 29 throws a bare RuntimeException from setDataSource when the video can't be
                // read.
            } finally {
                retriever.release()
            }
        }
    }

    private fun filled(images: Array<ImageBitmap?>): List<ImageBitmap> {
        var last = images.firstOrNull { it != null } ?: return emptyList()
        return images.map { image -> (image ?: last).also { last = it } }
    }

    companion object {
        const val COUNT = 24
        const val DETAIL_COUNT = COUNT * 5
    }
}

private class HttpMediaSource(private val client: OkHttpClient, private val url: String) :
    MediaDataSource() {
    private var size = -1L
    private var blockStart = 0L
    private var block = ByteArray(0)

    override fun getSize(): Long {
        if (size < 0) fetch(0)
        return size
    }

    override fun readAt(position: Long, buffer: ByteArray, offset: Int, length: Int): Int {
        if (size in 0..position) return -1
        if (position < blockStart || position >= blockStart + block.size) fetch(position)
        val from = (position - blockStart).toInt()
        if (from >= block.size) return -1
        val count = minOf(length, block.size - from)
        System.arraycopy(block, from, buffer, offset, count)
        return count
    }

    private fun fetch(position: Long) {
        val request =
            Request.Builder()
                .url(url)
                .header("Range", "bytes=$position-${position + BLOCK - 1}")
                .build()
        client.newCall(request).execute().use { response ->
            val ranged = response.code == 206
            if (!ranged && (response.code != 200 || position > 0)) {
                throw IOException("HTTP ${response.code}")
            }
            size =
                response.header("Content-Range")?.substringAfterLast('/')?.toLongOrNull()
                    ?: response.body.contentLength()
            val source = response.body.source()
            source.request(BLOCK.toLong())
            block = source.buffer.readByteArray(minOf(BLOCK.toLong(), source.buffer.size))
            blockStart = position
        }
    }

    override fun close() {}

    private companion object {
        const val BLOCK = 1 shl 20
    }
}

@Composable
internal fun FilmStrip(
    filmstrip: Filmstrip?,
    track: TrimTrack,
    aspect: Float,
    inset: Dp,
    modifier: Modifier = Modifier,
) {
    val placeholder = Color.White.copy(alpha = 0.12f)
    Canvas(modifier.clipToBounds()) {
        val points = 1.dp.toPx()
        val height = size.height / points
        val tile = maxOf(12f, height * aspect)
        val scale = track.pointsPerSecond
        if (scale <= 0) return@Canvas
        val span = tile / scale
        val left = inset.value
        val low = maxOf(0.0, track.time(-left.toDouble()))
        val high = minOf(track.duration, track.time(size.width / points - left.toDouble()))
        val first = floor(low / span).toInt()
        val last = ceil(high / span).toInt()
        val end = left + track.position(track.duration).toFloat()
        for (index in first until maxOf(first, last)) {
            val x = left + track.position(index * span).toFloat()
            val width = minOf(tile, maxOf(0f, end - x))
            clipRect(x * points, 0f, (x + width) * points, size.height) {
                val image =
                    filmstrip?.thumbnail((index + 0.5) * span, detailed = track.zoom != null)
                if (image == null) {
                    drawRect(placeholder, Offset(x * points, 0f), Size(width * points, size.height))
                    return@clipRect
                }
                val fill = maxOf(tile * points / image.width, size.height / image.height)
                val drawn =
                    IntSize((image.width * fill).roundToInt(), (image.height * fill).roundToInt())
                drawImage(
                    image,
                    dstOffset =
                        IntOffset(
                            (x * points + (tile * points - drawn.width) / 2).roundToInt(),
                            ((size.height - drawn.height) / 2).roundToInt(),
                        ),
                    dstSize = drawn,
                )
            }
        }
    }
}
