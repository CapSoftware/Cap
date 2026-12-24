package so.cap.mobile.app

import android.graphics.Bitmap
import android.media.MediaMetadataRetriever
import java.io.File

/** The middle of a frame of [video], in the wide shape the library shows, about [width] across. */
internal fun videoFrame(
    video: File,
    atSeconds: Double,
    width: Int,
    whole: Boolean = false,
): Bitmap? {
    val retriever = MediaMetadataRetriever()
    return try {
        retriever.setDataSource(video.path)
        retriever
            .getScaledFrameAtTime(
                (atSeconds * 1_000_000).toLong(),
                MediaMetadataRetriever.OPTION_CLOSEST_SYNC,
                width,
                width * TALLEST,
            )
            ?.let { frame ->
                if (whole) return@let frame
                val height = (frame.width * 9 / 16).coerceAtMost(frame.height)
                Bitmap.createBitmap(frame, 0, (frame.height - height) / 2, frame.width, height)
            }
    } catch (_: RuntimeException) {
        null
    } finally {
        retriever.release()
    }
}

// The frame is fitted inside the size asked for, so the height only has to be enough.
private const val TALLEST = 4
