package so.cap.mobile.features.cap

import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.BitmapRegionDecoder
import android.graphics.Rect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import coil3.disk.DiskCache
import java.io.IOException
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.withContext

/** The part of a picture that is looked at, in bands, and how many times smaller to read it. */
internal data class Bands(val sample: Int, val seen: IntRange)

internal class Band(val sample: Int, val index: Int, val top: Int, val rows: Int, image: Bitmap) {
    val image: ImageBitmap = image.asImageBitmap()
}

/**
 * Reads a screenshot from its file band by band. A long page is taller than a texture can be and
 * would take a phone's whole memory at once, and shrunk to fit it can't be read.
 */
internal class SharpPicture
private constructor(
    private val file: DiskCache.Snapshot,
    private val decoder: BitmapRegionDecoder,
    private val reading: CoroutineDispatcher,
) {
    private val width = decoder.width
    private val height = decoder.height

    var bands by mutableStateOf<List<Band>>(emptyList())
        private set

    /** What to read when the whole picture is drawn [drawn] wide and [from] to [to] can be seen. */
    fun bandsFor(drawn: Float, from: Float, to: Float): Bands {
        var sample = 1
        while (width / (sample * 2) >= drawn || width / sample > WIDEST) sample *= 2
        val rows = BAND * sample
        val last = (height - 1) / rows
        return Bands(
            sample,
            (from * height / rows).toInt().coerceIn(0, last)..(to * height / rows)
                    .toInt()
                    .coerceIn(0, last),
        )
    }

    suspend fun show(wanted: Bands) {
        val (sample, seen) = wanted
        val last = (height - 1) / (BAND * sample)
        val near = (seen.first - 1).coerceAtLeast(0)..(seen.last + 1).coerceAtMost(last)
        bands = bands.filter { it.sample != sample || it.index in near }
        for (index in near.sortedBy { it !in seen }) {
            if (bands.any { it.sample == sample && it.index == index }) continue
            val band = withContext(reading) { read(sample, index) } ?: continue
            bands = (bands + band).sortedByDescending { it.sample }
            if (seen.all { row -> bands.any { it.sample == sample && it.index == row } })
                bands = bands.filter { it.sample == sample }
        }
    }

    private fun read(sample: Int, index: Int): Band? {
        val top = index * BAND * sample
        val rows = minOf(BAND * sample, height - top)
        val options =
            BitmapFactory.Options().apply {
                inSampleSize = sample
                inPreferredConfig = Bitmap.Config.HARDWARE
            }
        val image = decoder.decodeRegion(Rect(0, top, width, top + rows), options) ?: return null
        return Band(sample, index, top, rows, image)
    }

    fun topOf(band: Band): Float = band.top.toFloat() / height

    fun bottomOf(band: Band): Float = (band.top + band.rows).toFloat() / height

    suspend fun close() =
        withContext(NonCancellable + reading) {
            decoder.recycle()
            file.close()
        }

    companion object {
        private const val BAND = 1024
        private const val WIDEST = 4096

        suspend fun open(file: DiskCache.Snapshot): SharpPicture? {
            val reading = Dispatchers.IO.limitedParallelism(1)
            return withContext(reading) {
                try {
                        @Suppress("DEPRECATION")
                        val decoder = BitmapRegionDecoder.newInstance(file.data.toString(), false)
                        SharpPicture(file, decoder, reading)
                    } catch (_: IOException) {
                        null
                    }
                    .also { if (it == null) file.close() }
            }
        }
    }
}
