package so.cap.mobile.features.settings

import android.graphics.Bitmap
import android.graphics.ImageDecoder
import android.media.MediaMetadataRetriever
import android.util.LruCache
import androidx.compose.runtime.Composable
import androidx.compose.runtime.State
import androidx.compose.runtime.produceState
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import java.io.File
import java.io.IOException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

private val recent = LruCache<Pair<File, Int>, ImageBitmap>(8)
private val decoding = Dispatchers.IO.limitedParallelism(2)

/** A frame of a recording, or a screenshot, read from this phone at about [side] pixels. */
@Composable
internal fun rememberPhonePicture(file: File, side: Int): State<ImageBitmap?> =
    produceState(recent[file to side], file, side) {
        if (value != null) return@produceState
        value =
            withContext(decoding) {
                    if (file.extension == "png") screenshot(file, side) else frame(file, side)
                }
                ?.asImageBitmap()
                ?.also { recent.put(file to side, it) }
    }

private fun screenshot(file: File, side: Int): Bitmap? =
    try {
        ImageDecoder.decodeBitmap(ImageDecoder.createSource(file)) { decoder, info, _ ->
            decoder.setTargetSampleSize(maxOf(1, info.size.width / side))
        }
    } catch (_: IOException) {
        null
    }

private fun frame(file: File, side: Int): Bitmap? {
    val reader = MediaMetadataRetriever()
    return try {
        reader.setDataSource(file.path)
        reader.getScaledFrameAtTime(-1, MediaMetadataRetriever.OPTION_CLOSEST_SYNC, side, side)
    } catch (_: RuntimeException) {
        null
    } finally {
        try {
            reader.release()
        } catch (_: IOException) {}
    }
}
