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
import kotlin.math.roundToLong
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.ensureActive
import so.cap.kit.LumaFrame

/** When each frame of a recording appears. A still screen is recorded as one long frame. */
internal class FrameTimes private constructor(private val extractor: MediaExtractor) : Closeable {
    /** When the frame on show at [time] appeared. */
    fun shownAt(time: Double): Double = extractor.shownAt(time)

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
) = LumaReader(file, width).use { it.read(from, to, interval, each) }

/** Reads small pictures of a recording's brightness, and keeps its decoder for the next read. */
internal class LumaReader(private val file: File, private val width: Int) : Closeable {
    private class Source(val extractor: MediaExtractor) {
        val format = extractor.videoFormat()
        val turned = format.getInteger(MediaFormat.KEY_ROTATION, 0)
        val decoders = videoDecoders(format.mime).iterator()
        var codec: MediaCodec? = null

        // A decoder flushed before its first picture can lose what it was set up with.
        var used = false
    }

    private var source: Source? = null

    /** The same as [readLuma]. */
    suspend fun read(
        from: Double,
        to: Double,
        interval: Double = 0.0,
        each: (LumaFrame) -> Boolean,
    ) {
        val open = source ?: Source(videoExtractor(file)).also { source = it }
        var next = open.extractor.shownAt(from) - ROUNDING_MICROS / MICROS
        while (true) {
            val failure =
                try {
                    decode(open, next, to) { image, time ->
                        if (time < next) return@decode true
                        next = time + maxOf(interval, 1 / MICROS)
                        each(luma(image, time, width, open.turned))
                    }
                    return
                } catch (stopped: CancellationException) {
                    close()
                    throw stopped
                } catch (error: IOException) {
                    error
                } catch (error: IllegalStateException) {
                    error
                } catch (error: IllegalArgumentException) {
                    error
                }
            open.codec?.release()
            open.codec = null
            Log.w(TAG, "A video decoder could not read ${file.name}", failure)
            if (!open.decoders.hasNext()) {
                close()
                throw IOException("No video decoder could read ${file.name}", failure)
            }
        }
    }

    override fun close() {
        source?.codec?.release()
        source?.extractor?.release()
        source = null
    }

    private fun ready(source: Source): MediaCodec {
        source.codec?.let {
            if (source.used) {
                it.flush()
                return it
            }
            it.release()
            source.codec = null
            return start(source, it.name)
        }
        if (!source.decoders.hasNext()) throw IOException("No video decoder for ${file.name}")
        return start(source, source.decoders.next())
    }

    private fun start(source: Source, name: String): MediaCodec {
        source.format.setInteger(
            MediaFormat.KEY_COLOR_FORMAT,
            MediaCodecInfo.CodecCapabilities.COLOR_FormatYUV420Flexible,
        )
        val codec = MediaCodec.createByCodecName(name)
        source.codec = codec
        source.used = false
        codec.configure(source.format, null, null, 0)
        codec.start()
        return codec
    }

    private suspend fun decode(
        source: Source,
        from: Double,
        to: Double,
        each: (Image, Double) -> Boolean,
    ) {
        val extractor = source.extractor
        extractor.seekTo(
            (from * MICROS).roundToLong().coerceAtLeast(0),
            MediaExtractor.SEEK_TO_PREVIOUS_SYNC,
        )
        val codec = ready(source)
        val info = MediaCodec.BufferInfo()
        var past = 0
        var sent = false
        while (true) {
            currentCoroutineContext().ensureActive()
            while (!sent) {
                val input = codec.dequeueInputBuffer(0)
                if (input < 0) break
                val size =
                    if (past >= REORDER_DEPTH) -1
                    else extractor.readSampleData(checkNotNull(codec.getInputBuffer(input)), 0)
                if (size < 0) {
                    codec.queueInputBuffer(input, 0, 0, 0, MediaCodec.BUFFER_FLAG_END_OF_STREAM)
                    sent = true
                } else {
                    if (extractor.sampleTime / MICROS > to) past++
                    codec.queueInputBuffer(input, 0, size, extractor.sampleTime, 0)
                    extractor.advance()
                }
            }
            val output = codec.dequeueOutputBuffer(info, if (sent) WAIT_MICROS else SHORT_WAIT)
            if (output < 0) continue
            source.used = true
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
    }
}

/** When the frame on show at [time] appeared. The track being read has to be selected. */
private fun MediaExtractor.shownAt(time: Double): Double {
    val wanted = (time * MICROS).roundToLong() + ROUNDING_MICROS
    seekTo(wanted, MediaExtractor.SEEK_TO_PREVIOUS_SYNC)
    var shown = sampleTime
    if (shown !in 0..wanted) return time
    var past = 0
    while (past < REORDER_DEPTH && advance()) {
        val next = sampleTime
        if (next > wanted) past++ else if (next > shown) shown = next
    }
    return shown / MICROS
}

/**
 * When the stretches of a recording that can be read on their own begin: at key frames that are at
 * least [least] frames apart, and again after [most] frames where there is none.
 */
internal fun stretchStarts(file: File, least: Int, most: Int): DoubleArray {
    val extractor = videoExtractor(file)
    try {
        val starts = mutableListOf<Double>()
        var count = 0
        while (extractor.sampleTime >= 0) {
            val key = extractor.sampleFlags and MediaExtractor.SAMPLE_FLAG_SYNC != 0
            if (starts.isEmpty() || (key && count >= least) || count == most) {
                starts += extractor.sampleTime / MICROS
                count = 0
            }
            count++
            extractor.advance()
        }
        if (starts.isEmpty()) throw IOException("No frames in ${file.name}")
        return starts.sorted().toDoubleArray()
    } finally {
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
    val across = step * pixel
    val sums = IntArray(width)
    val luma = ByteArray(width * height)
    for (y in 0 until height) {
        sums.fill(0)
        for (line in 0 until step) {
            buffer.position((crop.top + y * step + line) * plane.rowStride + crop.left * pixel)
            buffer.get(row, 0, span)
            for (x in 0 until width) {
                var sum = 0
                var at = x * across
                val end = at + across
                while (at < end) {
                    sum += row[at].toInt() and 0xFF
                    at += pixel
                }
                sums[x] += sum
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
private const val WAIT_MICROS = 10_000L
private const val SHORT_WAIT = 1_000L
