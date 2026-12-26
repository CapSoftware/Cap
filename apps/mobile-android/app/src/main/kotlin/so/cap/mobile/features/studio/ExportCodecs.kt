package so.cap.mobile.features.studio

import android.content.Context
import android.graphics.PixelFormat
import android.graphics.SurfaceTexture
import android.hardware.HardwareBuffer
import android.media.Image
import android.media.ImageReader
import android.media.ImageWriter
import android.media.MediaCodec
import android.media.MediaCodecInfo
import android.media.MediaCodecInfo.CodecCapabilities
import android.media.MediaCodecInfo.CodecProfileLevel
import android.media.MediaCodecList
import android.media.MediaFormat
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.HandlerThread
import android.view.Surface
import androidx.annotation.OptIn
import androidx.media3.common.util.UnstableApi
import androidx.media3.common.util.Util
import java.io.Closeable
import java.nio.ByteBuffer
import java.util.ArrayDeque
import java.util.concurrent.locks.ReentrantLock
import kotlin.concurrent.withLock
import so.cap.kit.YuvMatrix
import so.cap.media.H264
import so.cap.media.VideoFormat

internal class DecoderFailed(cause: Throwable?, message: String = "Decoding failed") :
    Exception(message, cause)

internal class EncoderFailed(cause: Throwable?, message: String = "Encoding failed") :
    Exception(message, cause)

/**
 * Decodes [samples] of a track, in the order they play, on the thread that draws them. Their
 * colours are the ones the phone gives a decoded texture or, when those are wrong, worked out by
 * [conversion] from the decoder's own numbers.
 */
internal class PictureDecoder(
    private val context: Context,
    private val track: VideoTrack,
    samples: List<Int>,
    canvas: ExportCanvas,
    private val conversion: YuvMatrix?,
    private val softwareOnly: Boolean,
) : Closeable {
    private val external = if (conversion == null) canvas.externalTexture() else 0
    private val textures = conversion?.let { YuvTextures() }
    private val runs = ArrayDeque(forwardRuns(samples))
    private var run = next()
    private var last = -1

    /** Waits until [sample] is decoded, and gives it. It lasts until the next is asked for. */
    fun picture(sample: Int): Picture {
        if (sample < last) {
            run.close()
            run = next()
        }
        last = sample
        return run.picture(sample)
    }

    private fun next(): RunDecoder {
        val wanted = runs.removeFirst()
        return if (conversion == null) TextureRun(context, track, wanted, external, softwareOnly)
        else NumbersRun(track, wanted, checkNotNull(textures), conversion, softwareOnly)
    }

    override fun close() = run.close()
}

/** Clips can be put in another order, but a decoder only goes forwards. */
internal fun forwardRuns(samples: List<Int>): List<IntArray> {
    val runs = mutableListOf<MutableList<Int>>()
    for (sample in samples) {
        val last = runs.lastOrNull()?.last()
        if (last == null || sample < last) runs += mutableListOf(sample)
        else if (sample > last) runs.last() += sample
    }
    return runs.map { it.toIntArray() }
}

/**
 * Decodes the [wanted] samples, which only go forwards. It runs ahead of the caller on its own
 * thread by as many pictures as the decoder may leave waiting.
 */
private abstract class RunDecoder(
    protected val track: VideoTrack,
    private val wanted: IntArray,
) : Closeable {
    protected val lock = ReentrantLock()
    protected val changed = lock.newCondition()
    private val thread = HandlerThread("export-decoder").apply { start() }
    protected val handler = Handler(thread.looper)
    private val reader = track.reader()
    protected lateinit var codec: MediaCodec
        private set

    private var feeding = false
    private var fed = false
    private var fedThrough = 0
    protected val decoded = ArrayDeque<Pair<Int, Int>>()
    protected var ended = false
        private set

    protected var failure: Throwable? = null
        private set

    protected var closed = false
        private set

    protected fun start(request: MediaFormat, surface: Surface?, softwareOnly: Boolean) {
        var failure: Exception? = null
        for (info in decoders(request, softwareOnly)) {
            val codec =
                try {
                    MediaCodec.createByCodecName(info.name)
                } catch (error: Exception) {
                    failure = error
                    continue
                }
            try {
                codec.setCallback(callback(), handler)
                codec.configure(request, surface, null, 0)
                this.codec = codec
                codec.start()
                return
            } catch (error: RuntimeException) {
                failure = error
                codec.release()
            }
        }
        release()
        throw DecoderFailed(failure, "No decoder for ${track.format}")
    }

    /** Waits until [sample], one of the wanted ones, is there. */
    abstract fun picture(sample: Int): Picture

    /** Waits for [arrived]. False when the track is over before that. Called with the lock held. */
    protected fun await(arrived: () -> Boolean): Boolean {
        val deadline = System.nanoTime() + STALL_NS
        while (!arrived()) {
            failure?.let { throw DecoderFailed(it) }
            if (ended && isIdle()) return false
            val left = deadline - System.nanoTime()
            if (left <= 0) throw DecoderFailed(null, "The decoder stalled")
            changed.awaitNanos(left)
        }
        return true
    }

    protected open fun isIdle() = decoded.isEmpty()

    /** Called with the lock held when there is more in [decoded]. */
    protected abstract fun arrived()

    private fun callback() =
        object : MediaCodec.Callback() {
            override fun onInputBufferAvailable(codec: MediaCodec, index: Int) = guarded {
                feed(codec, index)
            }

            override fun onOutputBufferAvailable(
                codec: MediaCodec,
                index: Int,
                info: MediaCodec.BufferInfo,
            ) = guarded {
                lock.withLock {
                    val sample =
                        if (info.size == 0) -1
                        else track.samples.times.binarySearch(info.presentationTimeUs)
                    if (sample >= 0 && wanted.binarySearch(sample) >= 0) {
                        decoded.addLast(index to sample)
                        arrived()
                    } else {
                        codec.releaseOutputBuffer(index, false)
                    }
                    if (info.flags and MediaCodec.BUFFER_FLAG_END_OF_STREAM != 0) ended = true
                    changed.signalAll()
                }
            }

            override fun onError(codec: MediaCodec, e: MediaCodec.CodecException) = fail(e)

            override fun onOutputFormatChanged(codec: MediaCodec, format: MediaFormat) = Unit
        }

    /** Skips what no wanted picture is made from: the samples between one clip and the next. */
    private fun feed(codec: MediaCodec, index: Int) {
        if (fed) return
        val times = track.samples.times
        if (!needed()) {
            val next = nextWanted()
            if (next == null) {
                fed = true
                codec.queueInputBuffer(index, 0, 0, 0, MediaCodec.BUFFER_FLAG_END_OF_STREAM)
                return
            }
            val start = times[track.samples.groupStart(next)]
            reader.seek(start)
            while (!reader.ended && reader.timeUs < start) reader.advance()
            feeding = true
        }
        val buffer = checkNotNull(codec.getInputBuffer(index))
        val size = reader.read(buffer)
        val timeUs = reader.timeUs
        codec.queueInputBuffer(index, 0, size.coerceAtLeast(0), timeUs, 0)
        reader.advance()
        fedThrough = maxOf(fedThrough, times.binarySearch(timeUs) + 1)
    }

    /** Whether the next stored sample leads to a wanted one without a sync sample in between. */
    private fun needed(): Boolean {
        if (!feeding || reader.ended) return false
        if (!track.inOrder && !reader.isSync) return true
        val next = nextWanted() ?: return false
        return track.samples.groupStart(next) <= fedThrough
    }

    private fun nextWanted(): Int? {
        val found = wanted.binarySearch(fedThrough)
        return wanted.getOrNull(if (found >= 0) found else -found - 1)
    }

    private fun guarded(block: () -> Unit) {
        if (lock.withLock { closed }) return
        try {
            block()
        } catch (error: RuntimeException) {
            fail(error)
        }
    }

    private fun fail(error: Throwable) = lock.withLock {
        if (!closed) failure = failure ?: error
        changed.signalAll()
    }

    override fun close() {
        lock.withLock { closed = true }
        try {
            codec.stop()
        } catch (_: IllegalStateException) {}
        codec.release()
        release()
    }

    protected open fun release() {
        thread.quit()
        thread.join()
        reader.close()
    }

    private companion object {
        const val STALL_NS = 10_000_000_000L
    }
}

/** Decodes into a texture, which the phone turns into colours by itself. */
@OptIn(UnstableApi::class)
private class TextureRun(
    context: Context,
    track: VideoTrack,
    wanted: IntArray,
    private val id: Int,
    softwareOnly: Boolean,
) : RunDecoder(track, wanted) {
    private val texture = SurfaceTexture(id)
    private val surface = Surface(texture)
    private val maximumWaiting = Util.getMaxPendingFramesCountForMediaCodecDecoders(context)
    private val rendered = ArrayDeque<Int>()
    private var arrived = 0
    private val matrix = FloatArray(16)

    /** The sample now in the texture. */
    private var shown = -1

    init {
        texture.setDefaultBufferSize(track.width, track.height)
        texture.setOnFrameAvailableListener(
            {
                lock.withLock {
                    arrived++
                    changed.signalAll()
                }
            },
            handler,
        )
        val request = MediaFormat(track.format)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S)
            request.setInteger(MediaFormat.KEY_ALLOW_FRAME_DROP, 0)
        start(request, surface, softwareOnly)
    }

    override fun picture(sample: Int): Picture {
        while (shown < sample) {
            val more = lock.withLock { await { arrived > 0 }.also { if (it) arrived-- } }
            if (!more) {
                if (shown < 0) throw DecoderFailed(null, "Nothing decoded")
                break
            }
            texture.updateTexImage()
            texture.getTransformMatrix(matrix)
            lock.withLock {
                shown = rendered.removeFirst()
                arrived()
            }
        }
        return Picture(id, track.width, track.height, external = true, matrix = fromTop(matrix))
    }

    override fun isIdle() = decoded.isEmpty() && rendered.isEmpty()

    override fun arrived() {
        while (!closed && rendered.size < maximumWaiting && decoded.isNotEmpty()) {
            val (index, sample) = decoded.removeFirst()
            codec.releaseOutputBuffer(index, track.samples.times[sample] * 1_000)
            rendered.addLast(sample)
        }
    }

    override fun release() {
        surface.release()
        texture.release()
        super.release()
    }
}

/** Decodes into the video's own numbers, and leaves turning them into colours to the shader. */
private class NumbersRun(
    track: VideoTrack,
    wanted: IntArray,
    private val textures: YuvTextures,
    private val conversion: YuvMatrix,
    softwareOnly: Boolean,
) : RunDecoder(track, wanted) {
    private var shown = -1
    private var picture: Picture? = null

    init {
        val request = MediaFormat(track.format)
        request.setInteger(
            MediaFormat.KEY_COLOR_FORMAT,
            CodecCapabilities.COLOR_FormatYUV420Flexible,
        )
        start(request, null, softwareOnly)
    }

    override fun picture(sample: Int): Picture {
        while (shown < sample) {
            val (index, found) =
                lock.withLock {
                    if (await { decoded.isNotEmpty() }) decoded.removeFirst() else null
                } ?: break
            if (found >= sample) {
                picture = image(index).use { textures.upload(it, track.turned, conversion) }
            }
            codec.releaseOutputBuffer(index, false)
            shown = found
        }
        return picture ?: throw DecoderFailed(null, "Nothing decoded")
    }

    private fun image(index: Int): Image =
        try {
            codec.getOutputImage(index)
        } catch (error: IllegalStateException) {
            throw DecoderFailed(error)
        } ?: throw DecoderFailed(null, "Unreadable picture")

    override fun arrived() = Unit
}

private fun decoders(format: MediaFormat, softwareOnly: Boolean): List<MediaCodecInfo> {
    val mime = checkNotNull(format.getString(MediaFormat.KEY_MIME))
    return MediaCodecList(MediaCodecList.REGULAR_CODECS)
        .codecInfos
        .filter { !it.isEncoder && !it.isAlias && mime in it.supportedTypes }
        .filter { !softwareOnly || it.isSoftwareOnly }
}

/** What a [PictureEncoder] hands over, on its own thread. */
internal interface EncodedPictures {
    fun started(format: MediaFormat)

    fun encoded(data: ByteBuffer, info: MediaCodec.BufferInfo)
}

/** How an export's pictures are compressed. */
internal data class PictureFormat(
    val width: Int,
    val height: Int,
    val bitrate: Int,
    val rate: Int,
    /** The recording this has to continue, when it is not a whole video of its own. */
    val recorder: Recorder? = null,
) {
    /** Older recordings say nothing about their colours. */
    enum class Recorder {
        CURRENT,
        OLDER,
    }
}

/** Compresses what is drawn into [input], as fast as the encoder can. */
internal class PictureEncoder(
    format: PictureFormat,
    softwareOnly: Boolean,
    private val out: EncodedPictures,
) : Closeable {
    private val lock = ReentrantLock()
    private val changed = lock.newCondition()
    private val thread = HandlerThread("export-encoder").apply { start() }
    private val handler = Handler(thread.looper)
    private val codec: MediaCodec
    private val direct: Surface
    private val relay: EncoderSurfaceRelay?
    private var aimed = format.bitrate
    private var ended = false
    private var closed = false
    private var failure: Throwable? = null

    val input: Surface
        get() = relay?.input ?: direct

    init {
        val (started, surface) =
            try {
                started(format, softwareOnly)
            } catch (error: EncoderFailed) {
                thread.quit()
                throw error
            }
        codec = started
        direct = surface
        // Android 10's software AVC encoder leaves its input surface without a default size, so
        // frames rendered into it are 1x1 and the encoder rejects them. Relay them at the codec's
        // configured size, as recording already does in GlFrameRenderer.
        relay =
            if (Build.VERSION.SDK_INT == Build.VERSION_CODES.Q && codec.name == SOFTWARE_ENCODER)
                EncoderSurfaceRelay(surface, format.width, format.height)
            else null
    }

    private fun started(format: PictureFormat, softwareOnly: Boolean): Pair<MediaCodec, Surface> {
        var failure: Exception? = null
        for (info in encoders(softwareOnly)) {
            for (request in requests(info, format)) {
                val codec =
                    try {
                        MediaCodec.createByCodecName(info.name)
                    } catch (error: Exception) {
                        failure = error
                        continue
                    }
                try {
                    codec.setCallback(callback(), handler)
                    codec.configure(request, null, null, MediaCodec.CONFIGURE_FLAG_ENCODE)
                    val surface = codec.createInputSurface()
                    codec.start()
                    return codec to surface
                } catch (error: RuntimeException) {
                    failure = error
                    codec.release()
                }
            }
        }
        throw EncoderFailed(failure, "No encoder for ${format.width}x${format.height}")
    }

    /** Throws if the encoder has failed. Called between pictures. */
    fun check() = lock.withLock { failure?.let { throw EncoderFailed(it) } }

    /** Changes how many bits a second the pictures from about now on get. */
    fun aim(bitrate: Int) {
        if (bitrate == aimed) return
        aimed = bitrate
        codec.setParameters(
            Bundle().apply { putInt(MediaCodec.PARAMETER_KEY_VIDEO_BITRATE, bitrate) }
        )
    }

    /** Waits for the last picture to be compressed. */
    fun finish() {
        relay?.forward()
        codec.signalEndOfInputStream()
        lock.withLock {
            val deadline = System.nanoTime() + STALL_NS
            while (!ended) {
                failure?.let { throw EncoderFailed(it) }
                val left = deadline - System.nanoTime()
                if (left <= 0) throw EncoderFailed(null, "The encoder stalled")
                changed.awaitNanos(left)
            }
        }
    }

    private fun callback() =
        object : MediaCodec.Callback() {
            override fun onInputBufferAvailable(codec: MediaCodec, index: Int) = Unit

            override fun onOutputBufferAvailable(
                codec: MediaCodec,
                index: Int,
                info: MediaCodec.BufferInfo,
            ) {
                if (lock.withLock { closed }) return
                try {
                    if (info.size > 0 && info.flags and MediaCodec.BUFFER_FLAG_CODEC_CONFIG == 0) {
                        val data = checkNotNull(codec.getOutputBuffer(index))
                        data.position(info.offset).limit(info.offset + info.size)
                        out.encoded(data, info)
                    }
                    codec.releaseOutputBuffer(index, false)
                    if (info.flags and MediaCodec.BUFFER_FLAG_END_OF_STREAM != 0)
                        lock.withLock {
                            ended = true
                            changed.signalAll()
                        }
                } catch (error: Exception) {
                    fail(error)
                }
            }

            override fun onOutputFormatChanged(codec: MediaCodec, format: MediaFormat) =
                try {
                    out.started(format)
                } catch (error: Exception) {
                    fail(error)
                }

            override fun onError(codec: MediaCodec, e: MediaCodec.CodecException) = fail(e)
        }

    private fun fail(error: Throwable) = lock.withLock {
        if (!closed) failure = failure ?: error
        changed.signalAll()
    }

    override fun close() {
        lock.withLock { closed = true }
        try {
            codec.stop()
        } catch (_: IllegalStateException) {}
        relay?.release()
        codec.release()
        direct.release()
        thread.quit()
        thread.join()
    }

    private companion object {
        const val STALL_NS = 20_000_000_000L
        const val SOFTWARE_ENCODER = "c2.android.avc.encoder"
    }
}

private fun encoders(softwareOnly: Boolean): List<MediaCodecInfo> =
    MediaCodecList(MediaCodecList.REGULAR_CODECS)
        .codecInfos
        .filter {
            it.isEncoder && !it.isAlias && MediaFormat.MIMETYPE_VIDEO_AVC in it.supportedTypes
        }
        .filter { !softwareOnly || it.isSoftwareOnly }
        .sortedBy { if (it.isHardwareAccelerated) 0 else 1 }

/** The requests to try, from fastest and best to one every encoder accepts. */
private fun requests(info: MediaCodecInfo, format: PictureFormat): List<MediaFormat> {
    val capabilities = info.getCapabilitiesForType(MediaFormat.MIMETYPE_VIDEO_AVC)
    if (format.recorder != null) {
        return VideoFormat(format.width, format.height, format.rate, format.bitrate)
            .requests(capabilities, GROUP_SECONDS)
            .filter {
                it.containsKey(MediaFormat.KEY_COLOR_STANDARD) ==
                    (format.recorder == PictureFormat.Recorder.CURRENT)
            }
            .flatMap { listOf(MediaFormat(it).apply { hurry() }, it) }
    }
    val level = H264.level(format.width, format.height, format.rate)
    val profiles =
        listOf(CodecProfileLevel.AVCProfileHigh, CodecProfileLevel.AVCProfileMain).mapNotNull {
            profile ->
            profile.takeIf {
                capabilities.profileLevels.any { it.profile == profile && it.level >= level }
            }
        } + null
    return profiles.flatMap { profile ->
        listOf(true, false).map { fast ->
            MediaFormat.createVideoFormat(
                    MediaFormat.MIMETYPE_VIDEO_AVC,
                    format.width,
                    format.height,
                )
                .apply {
                    setInteger(
                        MediaFormat.KEY_COLOR_FORMAT,
                        CodecCapabilities.COLOR_FormatSurface,
                    )
                    setInteger(MediaFormat.KEY_BIT_RATE, format.bitrate)
                    setInteger(MediaFormat.KEY_FRAME_RATE, format.rate)
                    setFloat(MediaFormat.KEY_I_FRAME_INTERVAL, GROUP_SECONDS)
                    setInteger(MediaFormat.KEY_MAX_B_FRAMES, 0)
                    setInteger(MediaFormat.KEY_COLOR_STANDARD, colorStandard)
                    setInteger(MediaFormat.KEY_COLOR_RANGE, MediaFormat.COLOR_RANGE_LIMITED)
                    setInteger(
                        MediaFormat.KEY_COLOR_TRANSFER,
                        MediaFormat.COLOR_TRANSFER_SDR_VIDEO,
                    )
                    if (profile != null) {
                        setInteger(MediaFormat.KEY_PROFILE, profile)
                        setInteger(MediaFormat.KEY_LEVEL, level)
                    }
                    if (fast) hurry()
                }
        }
    }
}

private fun MediaFormat.hurry() {
    setInteger(MediaFormat.KEY_PRIORITY, 1)
    setInteger(MediaFormat.KEY_OPERATING_RATE, operatingRate)
}

// Android 10 converts drawn frames with BT.601 whatever it is asked for.
internal val colorStandard: Int
    get() =
        if (Build.VERSION.SDK_INT == Build.VERSION_CODES.Q) MediaFormat.COLOR_STANDARD_BT601_NTSC
        else MediaFormat.COLOR_STANDARD_BT709

// "As fast as you can" overflows inside these chips' encoders, so they get a rate they can count
// to.
private val operatingRate: Int
    get() =
        if (
            Build.VERSION.SDK_INT in Build.VERSION_CODES.S..Build.VERSION_CODES.UPSIDE_DOWN_CAKE &&
                Build.SOC_MODEL in
                    setOf("SM8550", "SM7450", "SM6450", "SC9863A", "T612", "T606", "T603")
        )
            1_000
        else Int.MAX_VALUE

private const val GROUP_SECONDS = 2f

private class EncoderSurfaceRelay(output: Surface, width: Int, height: Int) {
    private val thread = HandlerThread("so.cap.mobile.EncoderSurfaceRelay").apply { start() }
    private val handler = Handler(thread.looper)
    private val reader =
        ImageReader.newInstance(
            width,
            height,
            PixelFormat.RGBA_8888,
            2,
            HardwareBuffer.USAGE_GPU_COLOR_OUTPUT or HardwareBuffer.USAGE_VIDEO_ENCODE,
        )
    private val writer =
        try {
            ImageWriter.newInstance(output, 2, PixelFormat.RGBA_8888)
        } catch (error: RuntimeException) {
            reader.close()
            thread.quitSafely()
            throw error
        }

    val input: Surface
        get() = reader.surface

    init {
        reader.setOnImageAvailableListener({ forward() }, handler)
    }

    @Synchronized
    fun forward() {
        while (true) {
            val image =
                try {
                    reader.acquireNextImage()
                } catch (_: RuntimeException) {
                    null
                } ?: break
            try {
                writer.queueInputImage(image)
            } catch (_: RuntimeException) {
                image.close()
            }
        }
    }

    fun release() {
        reader.setOnImageAvailableListener(null, null)
        reader.close()
        writer.close()
        thread.quitSafely()
    }
}
