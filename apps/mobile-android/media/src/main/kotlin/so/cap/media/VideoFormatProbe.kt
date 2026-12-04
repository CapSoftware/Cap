package so.cap.media

import android.media.MediaCodec
import android.media.MediaFormat
import java.io.IOException
import java.util.concurrent.ConcurrentHashMap

object VideoFormatProbe {
    private val supported = ConcurrentHashMap<Triple<Int, Int, Int>, Boolean>()

    fun supports(width: Int, height: Int, framesPerSecond: Int): Boolean =
        supported.getOrPut(Triple(width, height, framesPerSecond)) {
            probe(width, height, framesPerSecond)
        }

    private fun probe(width: Int, height: Int, framesPerSecond: Int): Boolean {
        var codec: MediaCodec? = null
        return try {
            codec = MediaCodec.createEncoderByType(MediaFormat.MIMETYPE_VIDEO_AVC)
            val format =
                MediaFormat.createVideoFormat(MediaFormat.MIMETYPE_VIDEO_AVC, width, height).apply {
                    setInteger(
                        MediaFormat.KEY_COLOR_FORMAT,
                        android.media.MediaCodecInfo.CodecCapabilities.COLOR_FormatSurface,
                    )
                    setInteger(MediaFormat.KEY_BIT_RATE, VideoFormat.CAMERA_BITRATE)
                    setInteger(MediaFormat.KEY_FRAME_RATE, framesPerSecond)
                    setInteger(MediaFormat.KEY_I_FRAME_INTERVAL, 1)
                }
            codec.configure(format, null, null, MediaCodec.CONFIGURE_FLAG_ENCODE)
            true
        } catch (_: IOException) {
            false
        } catch (_: IllegalArgumentException) {
            false
        } catch (_: IllegalStateException) {
            false
        } catch (_: MediaCodec.CodecException) {
            false
        } finally {
            try {
                codec?.release()
            } catch (_: IllegalStateException) {}
        }
    }
}
