package so.cap.media

import android.media.MediaCodec
import android.media.MediaCodecInfo.CodecCapabilities
import android.media.MediaCodecInfo.CodecProfileLevel
import android.media.MediaFormat
import android.os.Bundle
import android.os.Handler
import android.view.Surface
import java.io.ByteArrayOutputStream
import java.nio.ByteBuffer

class VideoFormat(val width: Int, val height: Int, val fps: Int, val bitrate: Int) {
    companion object {
        const val CAMERA_BITRATE = 4_000_000

        fun screenBitrate(width: Int, height: Int): Int =
            minOf(8_000_000, maxOf(2_500_000, width * height * 2))
    }
}

internal class VideoEncoder(
    format: VideoFormat,
    keyFrameInterval: Float,
    handler: Handler,
    private val onParameters: (sps: ByteArray, pps: ByteArray) -> Unit,
    private val onSample: (data: ByteArray, timeUs: Long, sync: Boolean) -> Unit,
    private val onEnd: () -> Unit,
    private val onError: (IllegalStateException) -> Unit,
    private val endOfInput: VideoEndOfInput = VideoEndOfInput.SIGNAL,
) {
    private val codec = MediaCodec.createEncoderByType(MediaFormat.MIMETYPE_VIDEO_AVC)
    @Volatile private var released = false

    val codecName: String = codec.name
    val inputSurface: Surface

    init {
        val level = H264.level(format.width, format.height, format.fps)
        val offered =
            codec.codecInfo.getCapabilitiesForType(MediaFormat.MIMETYPE_VIDEO_AVC).profileLevels
        val profiles =
            listOf(CodecProfileLevel.AVCProfileHigh, CodecProfileLevel.AVCProfileMain).filter {
                profile ->
                offered.any { it.profile == profile && it.level >= level }
            } + null
        val configured = profiles.any { profile ->
            val request =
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
                        setInteger(MediaFormat.KEY_FRAME_RATE, format.fps)
                        setFloat(MediaFormat.KEY_I_FRAME_INTERVAL, keyFrameInterval)
                        setInteger(MediaFormat.KEY_MAX_B_FRAMES, 0)
                        if (profile != null) {
                            setInteger(MediaFormat.KEY_PROFILE, profile)
                            setInteger(MediaFormat.KEY_LEVEL, level)
                        }
                    }
            codec.setCallback(callback(), handler)
            try {
                codec.configure(request, null, null, MediaCodec.CONFIGURE_FLAG_ENCODE)
                true
            } catch (_: IllegalArgumentException) {
                codec.reset()
                false
            } catch (_: MediaCodec.CodecException) {
                codec.reset()
                false
            }
        }
        if (!configured) {
            codec.release()
            throw IllegalStateException(
                "No H.264 encoder accepted ${format.width}x${format.height}"
            )
        }
        try {
            inputSurface = codec.createInputSurface()
            codec.start()
        } catch (error: RuntimeException) {
            codec.release()
            throw error
        }
    }

    fun requestSyncFrame() {
        codec.setParameters(
            Bundle().apply { putInt(MediaCodec.PARAMETER_KEY_REQUEST_SYNC_FRAME, 0) }
        )
    }

    fun finish() {
        if (endOfInput == VideoEndOfInput.SIGNAL) codec.signalEndOfInputStream()
    }

    fun release() {
        released = true
        try {
            codec.stop()
        } catch (_: IllegalStateException) {}
        codec.release()
        inputSurface.release()
    }

    private fun callback() =
        object : MediaCodec.Callback() {
            override fun onInputBufferAvailable(codec: MediaCodec, index: Int) = Unit

            override fun onOutputBufferAvailable(
                codec: MediaCodec,
                index: Int,
                info: MediaCodec.BufferInfo,
            ) {
                if (released) return
                try {
                    val buffer = codec.getOutputBuffer(index)
                    if (buffer != null && info.flags and MediaCodec.BUFFER_FLAG_CODEC_CONFIG == 0) {
                        buffer.position(info.offset).limit(info.offset + info.size)
                        val sample = H264.lengthPrefixed(buffer)
                        if (sample.isNotEmpty()) {
                            onSample(
                                sample,
                                info.presentationTimeUs,
                                info.flags and MediaCodec.BUFFER_FLAG_KEY_FRAME != 0,
                            )
                        }
                    }
                    codec.releaseOutputBuffer(index, false)
                    if (info.flags and MediaCodec.BUFFER_FLAG_END_OF_STREAM != 0) onEnd()
                } catch (error: IllegalStateException) {
                    onError(error)
                }
            }

            override fun onError(codec: MediaCodec, e: MediaCodec.CodecException) {
                if (!released) onError(e)
            }

            override fun onOutputFormatChanged(codec: MediaCodec, format: MediaFormat) {
                val units =
                    listOf("csd-0", "csd-1").flatMap { key ->
                        format.getByteBuffer(key)?.let(H264::units).orEmpty()
                    }
                val sps = units.firstOrNull { H264.type(it) == H264.SPS }
                val pps = units.firstOrNull { H264.type(it) == H264.PPS }
                if (sps != null && pps != null) onParameters(sps, pps)
            }
        }
}

internal object H264 {
    const val SPS = 7
    const val PPS = 8

    fun type(unit: ByteArray): Int = unit[0].toInt() and 0x1F

    fun units(stream: ByteBuffer): List<ByteArray> {
        val bytes = ByteArray(stream.remaining()).also(stream.duplicate()::get)
        val units = ArrayList<ByteArray>()
        var start = -1
        var index = 0
        while (index + 3 <= bytes.size) {
            if (bytes[index] == ZERO && bytes[index + 1] == ZERO && bytes[index + 2] == ONE) {
                if (start >= 0) units += unit(bytes, start, index)
                start = index + 3
                index += 3
            } else {
                index += 1
            }
        }
        if (start >= 0) units += unit(bytes, start, bytes.size)
        return units.filter { it.isNotEmpty() }
    }

    fun lengthPrefixed(stream: ByteBuffer): ByteArray {
        val out = ByteArrayOutputStream(stream.remaining())
        for (unit in units(stream)) {
            if (type(unit) == SPS || type(unit) == PPS) continue
            out.write(ByteBuffer.allocate(4).putInt(unit.size).array())
            out.write(unit)
        }
        return out.toByteArray()
    }

    fun level(width: Int, height: Int, fps: Int): Int {
        val frame = ((width + 15) / 16) * ((height + 15) / 16)
        val rate = frame * fps
        return when {
            frame <= 1_620 && rate <= 40_500 -> CodecProfileLevel.AVCLevel3
            frame <= 3_600 && rate <= 108_000 -> CodecProfileLevel.AVCLevel31
            frame <= 5_120 && rate <= 216_000 -> CodecProfileLevel.AVCLevel32
            frame <= 8_192 && rate <= 245_760 -> CodecProfileLevel.AVCLevel4
            frame <= 8_704 && rate <= 522_240 -> CodecProfileLevel.AVCLevel42
            frame <= 22_080 && rate <= 589_824 -> CodecProfileLevel.AVCLevel5
            frame <= 36_864 && rate <= 983_040 -> CodecProfileLevel.AVCLevel51
            else -> CodecProfileLevel.AVCLevel52
        }
    }

    private fun unit(bytes: ByteArray, start: Int, limit: Int): ByteArray {
        var end = limit
        while (end > start && bytes[end - 1] == ZERO) end -= 1
        return bytes.copyOfRange(start, end)
    }

    private const val ZERO: Byte = 0
    private const val ONE: Byte = 1
}
