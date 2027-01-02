package so.cap.mobile.app

import android.graphics.Bitmap
import android.graphics.Color
import androidx.core.graphics.get

/**
 * The frame that [read] takes from a video. Android 10 now and then hands one over before its
 * decoder has drawn into it, all of it the green of a frame of zeros. Read again, it is right.
 */
internal inline fun decodedFrame(read: () -> Bitmap?): Bitmap? {
    var frame = read()
    repeat(MORE_READS) {
        if (frame?.isUndrawn() != true) return frame
        frame = read()
    }
    return frame
}

internal fun Bitmap.isUndrawn(): Boolean {
    val first = this[0, 0]
    if (Color.red(first) > NONE || Color.blue(first) > NONE || Color.green(first) !in ZEROS) {
        return false
    }
    return (1 until SAMPLES).all {
        this[(width - 1) * it / SAMPLES, (height - 1) * it / SAMPLES] == first
    }
}

internal const val MORE_READS = 2
private const val SAMPLES = 24
private const val NONE = 8
// 77 with the colours of HD video, 135 with the older ones.
private val ZEROS = 60..150
