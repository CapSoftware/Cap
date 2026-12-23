package so.cap.media

import android.media.MediaCodec
import android.media.MediaCodecInfo.CodecCapabilities
import android.media.MediaCodecInfo.CodecProfileLevel
import android.media.MediaCodecInfo.EncoderCapabilities
import android.media.MediaFormat
import android.os.Bundle
import android.os.Handler
import android.view.Surface
import java.nio.ByteBuffer
import kotlin.math.max
import kotlin.math.min

class VideoFormat(val width: Int, val height: Int, val fps: Int, val bitrate: Int) {
    // What a recording asks its encoder for, best first. A trim that copies a recording's samples
    // asks for the same, because the few pictures it draws itself have to share one track header.
    fun requests(capabilities: CodecCapabilities, keyFrameInterval: Float): List<MediaFormat> {
        val level = H264.level(width, height, fps)
        val profiles =
            listOf(CodecProfileLevel.AVCProfileHigh, CodecProfileLevel.AVCProfileMain).filter {
                profile ->
                capabilities.profileLevels.any { it.profile == profile && it.level >= level }
            } + null
        val variable =
            capabilities.encoderCapabilities?.isBitrateModeSupported(
                EncoderCapabilities.BITRATE_MODE_VBR
            ) == true
        return profiles.flatMap { profile ->
            listOf(
                tuned(request(profile, level, keyFrameInterval), variable),
                request(profile, level, keyFrameInterval),
            )
        }
    }

    private fun request(profile: Int?, level: Int, keyFrameInterval: Float): MediaFormat =
        MediaFormat.createVideoFormat(MediaFormat.MIMETYPE_VIDEO_AVC, width, height).apply {
            setInteger(MediaFormat.KEY_COLOR_FORMAT, CodecCapabilities.COLOR_FormatSurface)
            setInteger(MediaFormat.KEY_BIT_RATE, bitrate)
            setInteger(MediaFormat.KEY_FRAME_RATE, fps)
            setFloat(MediaFormat.KEY_I_FRAME_INTERVAL, keyFrameInterval)
            setInteger(MediaFormat.KEY_MAX_B_FRAMES, 0)
            if (profile != null) {
                setInteger(MediaFormat.KEY_PROFILE, profile)
                setInteger(MediaFormat.KEY_LEVEL, level)
            }
        }

    private fun tuned(request: MediaFormat, variable: Boolean): MediaFormat = request.apply {
        setInteger(MediaFormat.KEY_PRIORITY, REALTIME)
        setInteger(MediaFormat.KEY_OPERATING_RATE, fps)
        if (variable) {
            setInteger(MediaFormat.KEY_BITRATE_MODE, EncoderCapabilities.BITRATE_MODE_VBR)
        }
        setInteger(MediaFormat.KEY_COLOR_STANDARD, MediaFormat.COLOR_STANDARD_BT709)
        setInteger(MediaFormat.KEY_COLOR_RANGE, MediaFormat.COLOR_RANGE_LIMITED)
        setInteger(MediaFormat.KEY_COLOR_TRANSFER, MediaFormat.COLOR_TRANSFER_SDR_VIDEO)
    }

    companion object {
        private const val REALTIME = 0
        const val CAMERA_BITRATE = 4_000_000

        fun screenBitrate(width: Int, height: Int, fps: Int = 30): Int =
            scaled(width, height, fps, bitsPerPixel = 2.0, least = 2_500_000, most = 8_000_000)

        // Studio keeps this file as the source for every later export, so it is worth roughly twice
        // the bits of a recording that is only watched once.
        fun studioBitrate(width: Int, height: Int, fps: Int = 30): Int =
            scaled(width, height, fps, bitsPerPixel = 4.5, least = 6_000_000, most = 20_000_000)

        fun studioCameraBitrate(width: Int, height: Int, fps: Int = 30): Int =
            scaled(width, height, fps, bitsPerPixel = 3.5, least = 4_000_000, most = 12_000_000)

        fun cameraBitrate(fps: Int): Int = (CAMERA_BITRATE * motion(fps)).toInt()

        private fun scaled(
            width: Int,
            height: Int,
            fps: Int,
            bitsPerPixel: Double,
            least: Int,
            most: Int,
        ): Int {
            val wanted = width.toLong() * height * bitsPerPixel * motion(fps)
            return min(most, max(least, wanted.toInt()))
        }

        private fun motion(fps: Int): Double = 1 + 0.4 * ((fps - 30) / 30.0).coerceIn(0.0, 1.0)
    }
}

internal class VideoEncoder(
    private val format: VideoFormat,
    private val keyFrameInterval: Float,
    handler: Handler,
    private val onParameters: (sps: ByteArray, pps: ByteArray) -> Unit,
    private val onSample: (data: ByteBuffer, timeUs: Long, sync: Boolean) -> Unit,
    private val onEnd: () -> Unit,
    private val onError: (IllegalStateException) -> Unit,
    private val endOfInput: VideoEndOfInput = VideoEndOfInput.SIGNAL,
) {
    private val codec = MediaCodec.createEncoderByType(MediaFormat.MIMETYPE_VIDEO_AVC)
    @Volatile private var released = false
    private var broken = false

    val codecName: String = codec.name
    val inputSurface: Surface

    init {
        val capabilities = codec.codecInfo.getCapabilitiesForType(MediaFormat.MIMETYPE_VIDEO_AVC)
        val configured =
            format.requests(capabilities, keyFrameInterval).any { request ->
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

    fun setBitrate(bitrate: Int) {
        codec.setParameters(
            Bundle().apply { putInt(MediaCodec.PARAMETER_KEY_VIDEO_BITRATE, bitrate) }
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

    private fun fail(error: IllegalStateException) {
        if (released || broken) return
        broken = true
        onError(error)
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
                    if (
                        buffer != null &&
                            info.size > 0 &&
                            info.flags and MediaCodec.BUFFER_FLAG_CODEC_CONFIG == 0
                    ) {
                        buffer.position(info.offset).limit(info.offset + info.size)
                        onSample(
                            buffer,
                            info.presentationTimeUs,
                            info.flags and MediaCodec.BUFFER_FLAG_KEY_FRAME != 0,
                        )
                    }
                    if (released) return
                    codec.releaseOutputBuffer(index, false)
                    if (info.flags and MediaCodec.BUFFER_FLAG_END_OF_STREAM != 0) onEnd()
                } catch (error: IllegalStateException) {
                    fail(error)
                }
            }

            override fun onError(codec: MediaCodec, e: MediaCodec.CodecException) {
                fail(e)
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
