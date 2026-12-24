package so.cap.mobile.features.studio

import android.graphics.Bitmap
import android.graphics.Matrix
import android.media.Image
import android.media.MediaCodec
import android.media.MediaCodecInfo
import android.media.MediaCodecList
import android.media.MediaExtractor
import android.media.MediaFormat
import android.os.SystemClock
import androidx.core.graphics.createBitmap
import java.io.Closeable
import java.io.File
import java.io.IOException
import java.nio.ByteBuffer
import kotlin.math.abs
import kotlin.math.max
import kotlin.math.min

/** Points an extractor at a video, wherever that video is. */
typealias VideoSource = (MediaExtractor) -> Unit

fun File.asVideoSource(): VideoSource = { it.setDataSource(path) }

/**
 * Reads single frames out of a recording with one decoder that stays open, so a run of frames costs
 * a flush each instead of a new decoder each. Not thread safe.
 */
internal class FrameDecoder
private constructor(
    private val extractor: MediaExtractor,
    private val index: MediaExtractor,
    private val codec: MediaCodec,
    private val headers: List<ByteBuffer>,
) : Closeable {
    private class Waiting(val buffer: Int, val time: Long)

    private class Sample(val time: Long, val size: Int)

    private val info = MediaCodec.BufferInfo()
    private var format: MediaFormat? = null
    private val waiting = ArrayDeque<Waiting>()
    private var fed = NOWHERE
    private var ended = false
    private var isDrained = false
    private var used = false
    private var movedAt = 0L

    /** The time of the frame [follow] gave last. */
    var position = NOWHERE
        private set

    /** Seconds from the first key frame to the next, or 0 when there is only one. */
    val keySpacing: Double
        get() {
            index.seekTo(0, MediaExtractor.SEEK_TO_PREVIOUS_SYNC)
            val first = index.sampleTime
            index.seekTo(first + 1, MediaExtractor.SEEK_TO_NEXT_SYNC)
            return max(0, index.sampleTime - first) / 1e6
        }

    /** The start of the group of frames [time] is in. Two times in one group are cheap to reach. */
    fun group(time: Long): Long {
        index.seekTo(time, MediaExtractor.SEEK_TO_PREVIOUS_SYNC)
        return index.sampleTime
    }

    /**
     * The frame on show at [time], or null when it is the one given last. Moving forward carries on
     * from where the decoder is, which makes following a finger much cheaper than [read]. A frame
     * passed on the way is given instead when [isEnough] says so of its time; asking again carries
     * on from there.
     *
     * Frames come out in the order they are shown, so the one on show is the last before a later
     * one. Looking its time up instead would read the whole group a second time.
     */
    fun follow(
        time: Long,
        sampler: FrameSampler,
        isEnough: (at: Long) -> Boolean = { false },
    ): Bitmap? {
        val restarts = position == NOWHERE || time < position
        if (restarts || time > fed) {
            val sync = group(time)
            if (sync < 0) return null
            if (restarts || sync > fed) {
                stopFollowing()
                extractor.seekTo(sync, MediaExtractor.SEEK_TO_PREVIOUS_SYNC)
                fed = sync
            }
        }
        moved()
        while (true) {
            while (waiting.isNotEmpty()) {
                val frame = waiting.first()
                if (frame.time > time && position != NOWHERE) return null
                val next = waiting.getOrNull(1)
                val isOnShow = if (next == null) isDrained else next.time > time
                if (isOnShow || frame.time > time || isEnough(frame.time)) {
                    position = minOf(frame.time, time)
                    return give(sampler)
                }
                if (next == null) break
                codec.releaseOutputBuffer(waiting.removeFirst().buffer, false)
            }
            if (isDrained) return null
            if (!ended) feedNext()
            val output = codec.dequeueOutputBuffer(info, if (ended) WAIT_MICROS else SHORT_WAIT)
            if (!arrived(output)) continue
            isDrained = info.flags and MediaCodec.BUFFER_FLAG_END_OF_STREAM != 0
            if (info.size > 0) waiting += Waiting(output, info.presentationTimeUs)
            else codec.releaseOutputBuffer(output, false)
        }
    }

    private fun give(sampler: FrameSampler): Bitmap? {
        val buffer = waiting.removeFirst().buffer
        val picture = codec.getOutputImage(buffer)?.use { sampler.sample(it, format) }
        codec.releaseOutputBuffer(buffer, false)
        return picture
    }

    private fun feedNext() {
        val input = codec.dequeueInputBuffer(0)
        if (input < 0) return
        val size = extractor.readSampleData(checkNotNull(codec.getInputBuffer(input)), 0)
        moved()
        used = true
        if (size < 0) {
            codec.queueInputBuffer(input, 0, 0, 0, MediaCodec.BUFFER_FLAG_END_OF_STREAM)
            ended = true
            return
        }
        fed = extractor.sampleTime
        codec.queueInputBuffer(input, 0, size, fed, 0)
        extractor.advance()
    }

    private fun moved() {
        movedAt = SystemClock.elapsedRealtime()
    }

    /** Whether [output] is a buffer. A decoder that has stopped for good fails here. */
    private fun arrived(output: Int): Boolean {
        if (output == MediaCodec.INFO_OUTPUT_FORMAT_CHANGED) format = codec.outputFormat
        if (output >= 0) moved()
        else
            check(SystemClock.elapsedRealtime() - movedAt < STALLED_MILLIS) {
                "The decoder gives no more pictures"
            }
        return output >= 0
    }

    private fun stopFollowing() {
        waiting.clear()
        ended = false
        isDrained = false
        position = NOWHERE
        fed = NOWHERE
        flush()
    }

    /**
     * A flush before the decoder's first output can lose the stream's headers, and without them it
     * takes everything and gives nothing. So an unused decoder isn't flushed, and one that has yet
     * to answer gets its headers again.
     */
    private fun flush() {
        if (!used) return
        codec.flush()
        used = false
        if (format != null) return
        for (header in headers) {
            val input = codec.dequeueInputBuffer(STALLED_MILLIS * 1_000)
            check(input >= 0) { "The decoder takes no headers" }
            checkNotNull(codec.getInputBuffer(input)).put(header.duplicate())
            codec.queueInputBuffer(
                input,
                0,
                header.remaining(),
                0,
                MediaCodec.BUFFER_FLAG_CODEC_CONFIG,
            )
        }
    }

    /**
     * The frames shown at [times], which must be ascending microseconds. A key frame no more than
     * [tolerance] away stands in for the exact frame.
     */
    fun read(
        times: LongArray,
        tolerance: Long,
        sampler: FrameSampler,
        keepGoing: () -> Boolean,
        onFrame: (index: Int, frame: Bitmap) -> Unit,
    ) {
        stopFollowing()
        var next = 0
        while (next < times.size && keepGoing()) {
            val near = nearSyncs(times, next, tolerance)
            if (near.isNotEmpty()) {
                decodeSyncs(near, next, sampler, keepGoing, onFrame)
                next += near.size
                continue
            }
            val sync = syncBefore(times[next])
            if (sync < 0) return
            var last = next
            while (last < times.lastIndex && syncBefore(times[last + 1]) == sync) last++
            next = decodeUpTo(times, next, last, sync, sampler, keepGoing, onFrame)
        }
    }

    /** The key frames that can stand in for [times], from [first] on until one has none near. */
    private fun nearSyncs(times: LongArray, first: Int, tolerance: Long): LongArray {
        val syncs = LongArray(times.size - first)
        var found = 0
        while (found < syncs.size) {
            val time = times[first + found]
            extractor.seekTo(time, MediaExtractor.SEEK_TO_CLOSEST_SYNC)
            if (extractor.sampleTime < 0 || abs(extractor.sampleTime - time) > tolerance) break
            syncs[found++] = extractor.sampleTime
        }
        return syncs.copyOf(found)
    }

    /** Key frames need nothing before them, so they go through the decoder in one run. */
    private fun decodeSyncs(
        syncs: LongArray,
        first: Int,
        sampler: FrameSampler,
        keepGoing: () -> Boolean,
        onFrame: (index: Int, frame: Bitmap) -> Unit,
    ) {
        var feeding = 0
        var next = 0
        decode(
            keepGoing,
            sample = { buffer ->
                while (
                    feeding in 1 until syncs.size && syncs[feeding] == syncs[feeding - 1]
                ) feeding++
                if (feeding == syncs.size) null
                else {
                    extractor.seekTo(syncs[feeding++], MediaExtractor.SEEK_TO_PREVIOUS_SYNC)
                    buffer.takeSample()
                }
            },
        ) { image, time ->
            val frame = sampler.sample(image, format)
            while (next < syncs.size && syncs[next] <= time) onFrame(first + next++, frame)
        }
    }

    /** Copies the sample the extractor is at and gives its time and size, or null at the end. */
    private fun ByteBuffer.takeSample(): Sample? {
        val size = extractor.readSampleData(this, 0)
        return if (size < 0) null else Sample(extractor.sampleTime, size)
    }

    private fun syncBefore(time: Long): Long {
        extractor.seekTo(time, MediaExtractor.SEEK_TO_PREVIOUS_SYNC)
        return extractor.sampleTime
    }

    private fun decodeUpTo(
        times: LongArray,
        first: Int,
        last: Int,
        sync: Long,
        sampler: FrameSampler,
        keepGoing: () -> Boolean,
        onFrame: (index: Int, frame: Bitmap) -> Unit,
    ): Int {
        val shown = LongArray(last - first + 1) { sync }
        shownAt(index, times, first, sync, shown)
        var next = first
        extractor.seekTo(sync, MediaExtractor.SEEK_TO_PREVIOUS_SYNC)
        val until = shown[last - first]
        var past = 0
        decode(
            keepGoing,
            sample = { buffer ->
                val sample = if (past < REORDER_DEPTH) buffer.takeSample() else null
                if (sample != null) {
                    if (sample.time > until) past++
                    extractor.advance()
                }
                sample
            },
        ) { image, time ->
            if (next > last || time != shown[next - first]) return@decode
            val frame = sampler.sample(image, format)
            while (next <= last && shown[next - first] == time) onFrame(next++, frame)
        }
        return last + 1
    }

    /**
     * Recordings hold a still screen as one long frame, so the frame on show can be seconds old.
     */
    private fun shownAt(
        index: MediaExtractor,
        times: LongArray,
        first: Int,
        sync: Long,
        shown: LongArray,
    ) {
        index.seekTo(sync, MediaExtractor.SEEK_TO_PREVIOUS_SYNC)
        val latest = times[first + shown.lastIndex]
        var past = 0
        while (past < REORDER_DEPTH && index.sampleTime >= 0) {
            val time = index.sampleTime
            for (at in shown.indices) {
                if (time <= times[first + at] && time > shown[at]) shown[at] = time
            }
            if (time > latest) past++
            index.advance()
        }
    }

    /** Decodes what [sample] puts in each buffer it is given, until it gives null. */
    private fun decode(
        keepGoing: () -> Boolean,
        sample: (ByteBuffer) -> Sample?,
        onImage: (Image, Long) -> Unit,
    ) {
        var fed = false
        var ended = false
        moved()
        while (keepGoing()) {
            if (!ended) {
                val input = codec.dequeueInputBuffer(if (fed) 0 else WAIT_MICROS)
                if (input >= 0) {
                    val next = sample(checkNotNull(codec.getInputBuffer(input)))
                    moved()
                    used = true
                    fed = true
                    ended = next == null
                    if (next != null) codec.queueInputBuffer(input, 0, next.size, next.time, 0)
                    else
                        codec.queueInputBuffer(
                            input,
                            0,
                            0,
                            0,
                            MediaCodec.BUFFER_FLAG_END_OF_STREAM,
                        )
                }
            }
            val output = codec.dequeueOutputBuffer(info, if (ended) WAIT_MICROS else SHORT_WAIT)
            if (!arrived(output)) continue
            if (info.size > 0) {
                val image = codec.getOutputImage(output) ?: throw IOException("Unreadable frame")
                image.use { onImage(it, info.presentationTimeUs) }
            }
            codec.releaseOutputBuffer(output, false)
            if (info.flags and MediaCodec.BUFFER_FLAG_END_OF_STREAM != 0) break
        }
        flush()
    }

    override fun close() {
        codec.release()
        extractor.release()
        index.release()
    }

    companion object {
        private const val NOWHERE = Long.MIN_VALUE
        private const val WAIT_MICROS = 10_000L
        private const val SHORT_WAIT = 1_000L
        private const val REORDER_DEPTH = 3
        private const val STALLED_MILLIS = 3_000L
        private val HEADERS = listOf("csd-0", "csd-1", "csd-2")

        /**
         * [spare] asks for a software decoder, which leaves the phone's few hardware decoders to
         * the preview.
         */
        fun open(file: File, spare: Boolean): FrameDecoder? = open(file.asVideoSource(), spare)

        fun open(source: VideoSource, spare: Boolean): FrameDecoder? {
            val extractor = extractor(source) ?: return null
            val index = extractor(source)
            if (index != null) {
                val format = extractor.getTrackFormat(extractor.sampleTrackIndex)
                format.setInteger(
                    MediaFormat.KEY_COLOR_FORMAT,
                    MediaCodecInfo.CodecCapabilities.COLOR_FormatYUV420Flexible,
                )
                val headers = HEADERS.mapNotNull { format.getByteBuffer(it)?.duplicate() }
                for (name in decoders(format, spare)) {
                    val codec = started(name, format) ?: continue
                    return FrameDecoder(extractor, index, codec, headers)
                }
                index.release()
            }
            extractor.release()
            return null
        }

        private fun extractor(source: VideoSource): MediaExtractor? {
            val extractor = MediaExtractor()
            try {
                source(extractor)
                for (track in 0 until extractor.trackCount) {
                    val mime = extractor.getTrackFormat(track).getString(MediaFormat.KEY_MIME)
                    if (mime?.startsWith("video/") != true) continue
                    extractor.selectTrack(track)
                    if (extractor.sampleTrackIndex >= 0) return extractor
                }
            } catch (_: IOException) {
                extractor.release()
                return null
            }
            extractor.release()
            return null
        }

        private fun started(name: String, format: MediaFormat): MediaCodec? {
            var codec: MediaCodec? = null
            return try {
                codec = MediaCodec.createByCodecName(name)
                codec.configure(format, null, null, 0)
                codec.start()
                codec
            } catch (_: IOException) {
                codec?.release()
                null
            } catch (_: IllegalArgumentException) {
                codec?.release()
                null
            } catch (_: IllegalStateException) {
                codec?.release()
                null
            }
        }

        private fun decoders(format: MediaFormat, spare: Boolean): List<String> {
            val mime = checkNotNull(format.getString(MediaFormat.KEY_MIME))
            return MediaCodecList(MediaCodecList.REGULAR_CODECS)
                .codecInfos
                .filter { info ->
                    !info.isEncoder && info.supportedTypes.any { it.equals(mime, true) }
                }
                .sortedBy { if (it.isSoftwareOnly == spare) 0 else 1 }
                .map { it.name }
        }
    }
}

/** Shrinks a decoded frame to a [width] by [height] picture, cropped evenly to that shape. */
internal class FrameSampler(val width: Int, val height: Int) {
    private val pixels = IntArray(width * height)
    private val sums = IntArray(max(width, height))
    private var row = ByteArray(0)
    private var chromaU = ByteArray(0)
    private var chromaV = ByteArray(0)

    fun sample(image: Image, format: MediaFormat?): Bitmap {
        val turn = format.integer(MediaFormat.KEY_ROTATION) ?: 0
        if (turn == 0) return sample(image, format, width, height)
        val sideways = turn % 180 != 0
        val picture =
            sample(image, format, if (sideways) height else width, if (sideways) width else height)
        val matrix = Matrix().apply { postRotate(turn.toFloat()) }
        return Bitmap.createBitmap(picture, 0, 0, picture.width, picture.height, matrix, false)
    }

    private fun sample(image: Image, format: MediaFormat?, width: Int, height: Int): Bitmap {
        val crop = image.cropRect
        val scale = min(crop.width().toFloat() / width, crop.height().toFloat() / height)
        val left = crop.left + (crop.width() - width * scale) / 2
        val top = crop.top + (crop.height() - height * scale) / 2
        val taps = min(MOST_TAPS, max(1, scale.toInt()))
        val (yPlane, uPlane, vPlane) = image.planes
        if (row.size < yPlane.rowStride) row = ByteArray(yPlane.rowStride)
        if (chromaU.size < uPlane.rowStride) chromaU = ByteArray(uPlane.rowStride)
        if (chromaV.size < vPlane.rowStride) chromaV = ByteArray(vPlane.rowStride)
        val columns =
            IntArray(width * taps) { index ->
                val x = left + (index / taps + (index % taps + 0.5f) / taps) * scale
                x.toInt().coerceIn(crop.left, crop.right - 1)
            }
        val matrix = YuvMatrix.of(format)
        for (y in 0 until height) {
            sums.fill(0)
            for (tap in 0 until taps) {
                val line =
                    (top + (y + (tap + 0.5f) / taps) * scale)
                        .toInt()
                        .coerceIn(crop.top, crop.bottom - 1)
                yPlane.readRow(line, row)
                for (index in columns.indices) {
                    sums[index / taps] += row[columns[index] * yPlane.pixelStride].toInt() and 0xFF
                }
            }
            val line = ((top + (y + 0.5f) * scale) / 2).toInt().coerceIn(0, image.height / 2 - 1)
            uPlane.readRow(line, chromaU)
            vPlane.readRow(line, chromaV)
            for (x in 0 until width) {
                val column = columns[x * taps + taps / 2] / 2
                pixels[y * width + x] =
                    matrix.argb(
                        sums[x] / (taps * taps),
                        chromaU[column * uPlane.pixelStride].toInt() and 0xFF,
                        chromaV[column * vPlane.pixelStride].toInt() and 0xFF,
                    )
            }
        }
        val bitmap = createBitmap(width, height)
        bitmap.setPixels(pixels, 0, width, 0, 0, width, height)
        return bitmap
    }

    private fun Image.Plane.readRow(line: Int, into: ByteArray) {
        val start = line * rowStride
        buffer.position(start)
        buffer.get(into, 0, min(rowStride, buffer.limit() - start))
    }

    private companion object {
        const val MOST_TAPS = 4
    }
}

private class YuvMatrix(
    private val offset: Int,
    private val gain: Int,
    private val redV: Int,
    private val greenU: Int,
    private val greenV: Int,
    private val blueU: Int,
) {
    fun argb(y: Int, u: Int, v: Int): Int {
        val light = (y - offset) * gain
        val blue = u - 128
        val red = v - 128
        val r = clamp(light + redV * red)
        val g = clamp(light - greenU * blue - greenV * red)
        val b = clamp(light + blueU * blue)
        return (0xFF shl 24) or (r shl 16) or (g shl 8) or b
    }

    private fun clamp(value: Int): Int = ((value + HALF) shr BITS).coerceIn(0, 255)

    companion object {
        private const val BITS = 10
        private const val HALF = 1 shl (BITS - 1)
        private val LIMITED_709 = YuvMatrix(16, 1192, 1836, 218, 546, 2163)
        private val LIMITED_601 = YuvMatrix(16, 1192, 1634, 401, 833, 2066)
        private val FULL_709 = YuvMatrix(0, 1024, 1613, 192, 479, 1900)
        private val FULL_601 = YuvMatrix(0, 1024, 1436, 352, 731, 1815)

        fun of(format: MediaFormat?): YuvMatrix {
            val full = format.integer(MediaFormat.KEY_COLOR_RANGE) == MediaFormat.COLOR_RANGE_FULL
            val standard = format.integer(MediaFormat.KEY_COLOR_STANDARD)
            val old =
                standard == MediaFormat.COLOR_STANDARD_BT601_PAL ||
                    standard == MediaFormat.COLOR_STANDARD_BT601_NTSC
            return if (old) if (full) FULL_601 else LIMITED_601
            else if (full) FULL_709 else LIMITED_709
        }
    }
}

private fun MediaFormat?.integer(key: String): Int? =
    if (this != null && containsKey(key)) getInteger(key) else null
