package so.cap.mobile.app

import android.graphics.Bitmap
import android.media.MediaMetadataRetriever
import androidx.core.graphics.scale
import java.io.File
import kotlin.math.roundToInt
import so.cap.kit.TellingStrip

/**
 * The middle of a frame of [video], or what is in it when that is blank, in the wide shape the
 * library shows, about [width] across.
 */
internal fun videoFrame(
    video: File,
    atSeconds: Double,
    width: Int,
    whole: Boolean = false,
): Bitmap? {
    val retriever = MediaMetadataRetriever()
    return try {
        retriever.setDataSource(video.path)
        decodedFrame {
            retriever.getScaledFrameAtTime(
                (atSeconds * 1_000_000).toLong(),
                MediaMetadataRetriever.OPTION_CLOSEST_SYNC,
                width,
                width * TALLEST,
            )
        }
            ?.let { frame ->
                if (whole) return@let frame
                val height = (frame.width * 9 / 16).coerceAtMost(frame.height)
                val room = frame.height - height
                val top = frame.tellingTop(usual = room / 2f / frame.width) * frame.width
                Bitmap.createBitmap(
                    frame,
                    0,
                    top.roundToInt().coerceIn(0, room),
                    frame.width,
                    height,
                )
            }
    } catch (_: RuntimeException) {
        null
    } finally {
        retriever.release()
    }
}

/** Where the wide strip of a tall picture starts, counted in widths of the picture. */
internal fun Bitmap.tellingTop(usual: Float): Float {
    val small = scale(TellingStrip.WIDTH, height * TellingStrip.WIDTH / width)
    val pixels = IntArray(small.width * small.height)
    small.getPixels(pixels, 0, small.width, 0, 0, small.width, small.height)
    val top = TellingStrip.top(pixels, (usual * TellingStrip.WIDTH).roundToInt())
    return if (top == null) usual else top.toFloat() / TellingStrip.WIDTH
}

// The frame is fitted inside the size asked for, so the height only has to be enough.
private const val TALLEST = 4
