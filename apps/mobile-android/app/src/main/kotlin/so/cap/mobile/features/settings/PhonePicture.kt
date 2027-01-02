package so.cap.mobile.features.settings

import android.graphics.Bitmap
import android.graphics.ImageDecoder
import android.graphics.Rect
import android.media.MediaMetadataRetriever
import android.util.LruCache
import androidx.compose.runtime.Composable
import androidx.compose.runtime.State
import androidx.compose.runtime.produceState
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import java.io.File
import java.io.IOException
import kotlin.math.roundToInt
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import so.cap.mobile.app.StoredPicture

private const val TALLEST = 3
private val recent = LruCache<Pair<StoredPicture, Int>, ImageBitmap>(8)
private val decoding = Dispatchers.IO.limitedParallelism(2)

/** A frame of a recording, or a screenshot, with its shorter side about [side] pixels. */
@Composable
internal fun rememberPhonePicture(picture: StoredPicture, side: Int): State<ImageBitmap?> =
    produceState(recent[picture to side], picture, side) {
        if (value != null) return@produceState
        value =
            withContext(decoding) {
                    if (picture.file.extension == "mp4") frame(picture, side)
                    else screenshot(picture.file, side)
                }
                ?.asImageBitmap()
                ?.also { recent.put(picture to side, it) }
    }

// A whole page can be 30,000 rows tall, and only its beginning is ever shown here.
private fun screenshot(file: File, side: Int): Bitmap? =
    try {
        ImageDecoder.decodeBitmap(ImageDecoder.createSource(file)) { decoder, info, _ ->
            val shrink = maxOf(1, minOf(info.size.width, info.size.height) / side)
            val width = maxOf(1, info.size.width / shrink)
            val height = maxOf(1, info.size.height / shrink)
            decoder.setTargetSize(width, height)
            decoder.crop = Rect(0, 0, width, minOf(height, width * TALLEST))
        }
    } catch (_: IOException) {
        null
    }

private fun frame(picture: StoredPicture, side: Int): Bitmap? {
    val shrink = side.toDouble() / minOf(picture.width, picture.height).coerceAtLeast(side)
    val reader = MediaMetadataRetriever()
    return try {
        reader.setDataSource(picture.file.path)
        reader.getScaledFrameAtTime(
            (picture.atSeconds * 1_000_000).toLong(),
            MediaMetadataRetriever.OPTION_CLOSEST_SYNC,
            (picture.width * shrink).roundToInt(),
            (picture.height * shrink).roundToInt(),
        )
    } catch (_: RuntimeException) {
        null
    } finally {
        try {
            reader.release()
        } catch (_: IOException) {}
    }
}
