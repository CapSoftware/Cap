package so.cap.mobile.features.studio

import android.media.Image
import android.media.MediaCodec
import android.media.MediaCodecInfo
import android.media.MediaCodecList
import android.media.MediaExtractor
import android.media.MediaFormat
import android.util.Log
import java.io.File
import java.io.IOException
import kotlin.coroutines.cancellation.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.withContext
import so.cap.kit.LumaFrame
import so.cap.kit.ZoomDetector
import so.cap.kit.ZoomSegment

suspend fun findZooms(
    screen: File,
    duration: Double,
    report: (Float) -> Unit,
): List<ZoomSegment> = findZooms(duration, report) { emit -> sampleLuma(screen, emit) }

suspend fun findZooms(
    duration: Double,
    report: (Float) -> Unit,
    frames: suspend (emit: (LumaFrame) -> Unit) -> Unit,
): List<ZoomSegment> {
    val detector = ZoomDetector()
    frames { frame ->
        detector.add(frame)
        report((frame.time / duration).toFloat().coerceIn(0f, 1f))
    }
    report(1f)
    return detector.suggestions(duration)
}

private suspend fun sampleLuma(screen: File, emit: (LumaFrame) -> Unit) =
    withContext(Dispatchers.Default) {
        val mimeType = videoMimeType(screen)
        val decoders = videoDecoderNames(mimeType)
        if (decoders.isEmpty()) throw IOException("No video decoder for $mimeType")
        val sampler = LumaSampler(emit)
        var failure: Exception? = null
        for (decoderName in decoders) {
            try {
                sampleLuma(screen, decoderName, sampler)
                return@withContext
            } catch (error: CancellationException) {
                throw error
            } catch (error: IOException) {
                Log.w(TAG, "Video decoder $decoderName failed during zoom analysis", error)
                failure = error
            } catch (error: IllegalStateException) {
                Log.w(TAG, "Video decoder $decoderName failed during zoom analysis", error)
                failure = error
            } catch (error: IllegalArgumentException) {
                Log.w(TAG, "Video decoder $decoderName failed during zoom analysis", error)
                failure = error
            }
        }
        throw IOException("No video decoder could read ${screen.name}", failure)
    }

private fun videoMimeType(screen: File): String {
    val extractor = MediaExtractor()
    try {
        extractor.setDataSource(screen.path)
        val track =
            (0 until extractor.trackCount).firstOrNull {
                val mime = extractor.getTrackFormat(it).getString(MediaFormat.KEY_MIME)
                mime?.startsWith("video/") == true
            } ?: throw IOException("No video track in ${screen.name}")
        return checkNotNull(extractor.getTrackFormat(track).getString(MediaFormat.KEY_MIME))
    } finally {
        extractor.release()
    }
}

private fun videoDecoderNames(mimeType: String): List<String> =
    MediaCodecList(MediaCodecList.REGULAR_CODECS)
        .codecInfos
        .filter { info ->
            !info.isEncoder && info.supportedTypes.any { it.equals(mimeType, ignoreCase = true) }
        }
        .sortedBy { if (it.isHardwareAccelerated) 0 else 1 }
        .map { it.name }

private class LumaSampler(private val emit: (LumaFrame) -> Unit) {
    private var next = 0.0

    fun frame(image: Image, time: Double) {
        if (time < next) return
        image.use { emit(luma(it, time)) }
        next = time + SAMPLE_INTERVAL
    }
}

private suspend fun sampleLuma(screen: File, decoderName: String, sampler: LumaSampler) {
    val extractor = MediaExtractor()
    var decoder: MediaCodec? = null
    try {
        extractor.setDataSource(screen.path)
        val track =
            (0 until extractor.trackCount).firstOrNull {
                val mime = extractor.getTrackFormat(it).getString(MediaFormat.KEY_MIME)
                mime?.startsWith("video/") == true
            } ?: throw IOException("No video track in ${screen.name}")
        extractor.selectTrack(track)
        val format = extractor.getTrackFormat(track)
        format.setInteger(
            MediaFormat.KEY_COLOR_FORMAT,
            MediaCodecInfo.CodecCapabilities.COLOR_FormatYUV420Flexible,
        )
        val codec = MediaCodec.createByCodecName(decoderName)
        decoder = codec
        codec.configure(format, null, null, 0)
        codec.start()
        val info = MediaCodec.BufferInfo()
        var sent = false
        var finished = false
        while (!finished) {
            currentCoroutineContext().ensureActive()
            if (!sent) {
                val input = codec.dequeueInputBuffer(WAIT_MICROS)
                if (input >= 0) {
                    val size =
                        extractor.readSampleData(checkNotNull(codec.getInputBuffer(input)), 0)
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
                        codec.queueInputBuffer(input, 0, size, extractor.sampleTime, 0)
                        extractor.advance()
                    }
                }
            }
            val output = codec.dequeueOutputBuffer(info, WAIT_MICROS)
            if (output < 0) continue
            val time = info.presentationTimeUs / 1_000_000.0
            if (info.size > 0) {
                val image =
                    codec.getOutputImage(output) ?: throw IOException("Unreadable frame at $time")
                sampler.frame(image, time)
            }
            codec.releaseOutputBuffer(output, false)
            finished = info.flags and MediaCodec.BUFFER_FLAG_END_OF_STREAM != 0
        }
    } finally {
        decoder?.release()
        extractor.release()
    }
}

private fun luma(image: Image, time: Double): LumaFrame {
    val crop = image.cropRect
    val plane = image.planes[0]
    val buffer = plane.buffer
    val pixel = plane.pixelStride
    val step = (crop.width() + SAMPLE_WIDTH - 1) / SAMPLE_WIDTH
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
    return LumaFrame(time, width, height, luma)
}

private const val TAG = "ZoomAnalyzer"
private const val SAMPLE_WIDTH = 180
private const val SAMPLE_INTERVAL = 0.2
private const val WAIT_MICROS = 10_000L
