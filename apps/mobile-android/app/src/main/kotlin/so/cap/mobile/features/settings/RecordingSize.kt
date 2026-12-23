package so.cap.mobile.features.settings

import so.cap.media.ScreenSize
import so.cap.media.VideoFormat
import so.cap.mobile.features.record.RecordingVideoFormats

// The microphone and phone sound are mixed into one AAC track at this rate.
private const val AUDIO_BITS_PER_SECOND = 96_000L

fun screenBytesPerMinute(screen: ScreenSize, quality: Int, framesPerSecond: Int): Long {
    val format =
        RecordingVideoFormats.screen(
            screen.width,
            screen.height,
            quality,
            framesPerSecond,
            capFrameRate = { _, _, rate -> rate },
        )
    val video = VideoFormat.screenBitrate(format.width, format.height).toLong()
    return (video + AUDIO_BITS_PER_SECOND) * 60 / 8
}
