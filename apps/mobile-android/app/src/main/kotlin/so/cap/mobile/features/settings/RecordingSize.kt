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
        (VideoFormat.screenBitrate(format.width, format.height, format.fps) +
            AUDIO_BITS_PER_SECOND) * 60 / 8

    private companion object {
        val ANY_RATE = { _: Int, _: Int, rate: Int -> rate }
    }
}
