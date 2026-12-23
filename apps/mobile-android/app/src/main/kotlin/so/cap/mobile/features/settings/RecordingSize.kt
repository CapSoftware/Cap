package so.cap.mobile.features.settings

import so.cap.media.ScreenSize
import so.cap.media.VideoFormat
import so.cap.mobile.features.record.RecordingVideoFormats

// The microphone and phone sound are mixed into one AAC track at this rate.
private const val AUDIO_BITS_PER_SECOND = 96_000L

class RecordingSize(
    private val screen: ScreenSize,
    private val quality: Int,
    private val framesPerSecond: Int,
) {
    private val format =
        RecordingVideoFormats.screen(
            screen.width,
            screen.height,
            quality,
            framesPerSecond,
            ANY_RATE,
        )

    val instantBytesPerMinute: Long =
        perMinute(VideoFormat.screenBitrate(format.width, format.height, format.fps))

    fun studioBytesPerMinute(withCamera: Boolean): Long {
        val camera =
            RecordingVideoFormats.camera(quality, framesPerSecond, landscape = false, ANY_RATE)
        return perMinute(
            VideoFormat.studioBitrate(format.width, format.height, format.fps),
            if (withCamera) VideoFormat.studioCameraBitrate(camera.width, camera.height, camera.fps)
            else 0,
        )
    }

    private fun perMinute(vararg video: Int): Long =
        (video.sumOf { it.toLong() } + AUDIO_BITS_PER_SECOND) * 60 / 8

    private companion object {
        val ANY_RATE = { _: Int, _: Int, rate: Int -> rate }
    }
}
