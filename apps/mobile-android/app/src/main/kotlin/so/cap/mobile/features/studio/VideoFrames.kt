package so.cap.mobile.features.studio

import android.media.Image
import android.media.MediaCodec
import android.media.MediaCodecInfo
import android.media.MediaCodecList
import android.media.MediaExtractor
import android.media.MediaFormat
import android.util.Log
import java.io.Closeable
import java.io.File
import java.io.IOException
import kotlin.coroutines.cancellation.CancellationException
import kotlin.math.max
import kotlin.math.min
import kotlin.math.roundToLong
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.withContext
import so.cap.kit.HideFrames
import so.cap.kit.LumaFrame

/** When each frame of a recording appears. A still screen is recorded as one long frame. */
internal class FrameTimes private constructor(private val extractor: MediaExtractor) : Closeable {
    /** When the frame on show at [time] appeared. */
    fun shownAt(time: Double): Double {
        val wanted = (time * MICROS).roundToLong() + ROUNDING_MICROS
        extractor.seekTo(wanted, MediaExtractor.SEEK_TO_PREVIOUS_SYNC)
        var shown = extractor.sampleTime
        if (shown !in 0..wanted) return time
        var past = 0
        while (past < REORDER_DEPTH && extractor.advance()) {
            val next = extractor.sampleTime
            if (next > wanted) past++ else if (next > shown) shown = next
        }
        return shown / MICROS
    }

    override fun close() = extractor.release()

    companion object {
        fun open(file: File): FrameTimes = FrameTimes(videoExtractor(file))
    }
}

/**
 * Hands over the recording's frames from the one on show at [from] up to [to] as small pictures of
 * their brightness, about [width] wide and at least [interval] apart, until [each] returns false.
 */
internal suspend fun readLuma(
    file: File,
    width: Int,
    from: Double = 0.0,
    to: Double = Double.MAX_VALUE,
    interval: Double = 0.0,
    each: (LumaFrame) -> Boolean,
) {
    var next = FrameTimes.open(file).use { it.shownAt(from) } - ROUNDING_MICROS / MICROS
    var failure: Exception? = null
    val format = videoExtractor(file).run { videoFormat().also { release() } }
    val turned = format.getInteger(MediaFormat.KEY_ROTATION, 0)
    for (decoder in videoDecoders(format.mime)) {
        try {
            decode(file, decoder, next, to) { image, time ->
                if (time < next) return@decode true
                next = time + maxOf(interval, 1 / MICROS)
                each(luma(image, time, width, turned))
            }
            return
        } catch (stopped: CancellationException) {
            throw stopped
        } catch (error: IOException) {
            failure = error
        } catch (error: IllegalStateException) {
            failure = error
        } catch (error: IllegalArgumentException) {
            failure = error
        }
        Log.w(TAG, "Video decoder $decoder could not read ${file.name}", failure)
    }
    throw IOException("No video decoder could read ${file.name}", failure)
}

/** Frames for following a hidden area, small enough to compare quickly and still show letters. */
internal fun recordedFrames(file: File): HideFrames = HideFrames { from, to, backwards, each ->
    withContext(Dispatchers.Default) {
        if (!backwards) {
            readLuma(file, FOLLOWED_WIDTH, from, to, each = each)
            return@withContext
        }
        var last = to
        while (true) {
            val first = max(from, last - BACKWARDS_SECONDS)
            val frames = mutableListOf<LumaFrame>()
            readLuma(file, FOLLOWED_WIDTH, first, last) { frames.add(it) }
            for (frame in frames.asReversed()) if (!each(frame)) return@withContext
            if (first <= from) return@withContext
            last = min(first, frames.firstOrNull()?.time ?: first) - 1 / MICROS
        }
    }
}

private suspend fun decode(
    file: File,
    decoder: String,
    from: Double,
    to: Double,
    each: (Image, Double) -> Boolean,
) {
    val extractor = videoExtractor(file)
    var opened: MediaCodec? = null
    try {
        val format = extractor.videoFormat()
        format.setInteger(
            MediaFormat.KEY_COLOR_FORMAT,
            MediaCodecInfo.CodecCapabilities.COLOR_FormatYUV420Flexible,
        )
        extractor.seekTo(
            (from * MICROS).roundToLong().coerceAtLeast(0),
            MediaExtractor.SEEK_TO_PREVIOUS_SYNC,
        )
        val codec = MediaCodec.createByCodecName(decoder)
        opened = codec
        codec.configure(format, null, null, 0)
        codec.start()
        val info = MediaCodec.BufferInfo()
        var past = 0
        var sent = false
        while (true) {
            currentCoroutineContext().ensureActive()
            if (!sent) {
                val input = codec.dequeueInputBuffer(0)
                if (input >= 0) {
                    val size =
                        if (past >= REORDER_DEPTH) -1
                        else extractor.readSampleData(checkNotNull(codec.getInputBuffer(input)), 0)
                    if (size < 0) {
                        codec.queueInputBuffer(
                            input,
                            0,
                            0,
                            0,
                            MediaCodec.BUFFER_FLAG_END_OF_STREAM,
                        )
                        sent = true
                    } else {
                        if (extractor.sampleTime / MICROS > to) past++
                        codec.queueInputBuffer(input, 0, size, extractor.sampleTime, 0)
                        extractor.advance()
                    }
                }
            }
            val output = codec.dequeueOutputBuffer(info, if (sent) WAIT_MICROS else SHORT_WAIT)
            if (output < 0) continue
            val time = info.presentationTimeUs / MICROS
            var more = true
            if (info.size > 0 && time in from..to) {
                val image =
                    codec.getOutputImage(output) ?: throw IOException("Unreadable frame at $time")
                more = image.use { each(it, time) }
            }
            codec.releaseOutputBuffer(output, false)
            if (!more || info.flags and MediaCodec.BUFFER_FLAG_END_OF_STREAM != 0) return
        }
    } finally {
        opened?.release()
        extractor.release()
    }
}

private fun videoExtractor(file: File): MediaExtractor {
    val extractor = MediaExtractor()
    try {
        extractor.setDataSource(file.path)
        for (track in 0 until extractor.trackCount) {
            if (!extractor.getTrackFormat(track).mime.startsWith("video/")) continue
            extractor.selectTrack(track)
            return extractor
        }
    } catch (failure: IOException) {
        extractor.release()
        throw failure
    }
    extractor.release()
    throw IOException("No video track in ${file.name}")
}

private fun MediaExtractor.videoFormat(): MediaFormat =
    (0 until trackCount).map(::getTrackFormat).first { it.mime.startsWith("video/") }

private val MediaFormat.mime: String
    get() = getString(MediaFormat.KEY_MIME).orEmpty()

private fun videoDecoders(mime: String): List<String> =
    MediaCodecList(MediaCodecList.REGULAR_CODECS)
        .codecInfos
        .filter { info ->
            !info.isEncoder && info.supportedTypes.any { it.equals(mime, ignoreCase = true) }
        }
        .sortedBy { if (it.isHardwareAccelerated) 0 else 1 }
        .map { it.name }

private fun luma(image: Image, time: Double, limit: Int, turned: Int): LumaFrame {
    val crop = image.cropRect
    val plane = image.planes[0]
    val buffer = plane.buffer
    val pixel = plane.pixelStride
    val upright = if (turned % 180 == 0) crop.width() else crop.height()
    val step = (upright + limit - 1) / limit
    val width = crop.width() / step
    val height = crop.height() / step
    val span = (width * step - 1) * pixel + 1
    val row = ByteArray(span)
    val sums = IntArray(width)
    val luma = ByteArray(width * height)
    for (y in 0 until height) {
        sums.fill(0)
        for (line in 0 until step) {
            buffer.position((crop.top + y * step + line) * plane.rowStride + crop.left * pixel)
            buffer.get(row, 0, span)
            for (x in 0 until width) {
                for (offset in 0 until step) {
                    sums[x] += row[(x * step + offset) * pixel].toInt() and 0xFF
                }
            }
        }
        for (x in 0 until width) luma[y * width + x] = (sums[x] / (step * step)).toByte()
    }
    return LumaFrame(time, width, height, luma).turned(turned)
}

private const val TAG = "VideoFrames"
private const val MICROS = 1_000_000.0
private const val ROUNDING_MICROS = 1_000L
private const val REORDER_DEPTH = 3
private const val FOLLOWED_WIDTH = 270
private const val BACKWARDS_SECONDS = 1.0
private const val WAIT_MICROS = 10_000L
private const val SHORT_WAIT = 1_000L
