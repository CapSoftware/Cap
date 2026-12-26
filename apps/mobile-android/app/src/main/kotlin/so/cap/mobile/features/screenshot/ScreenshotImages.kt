package so.cap.mobile.features.screenshot

import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Canvas
import android.graphics.Paint
import android.graphics.RectF
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.core.graphics.createBitmap
import androidx.core.graphics.scale
import java.io.ByteArrayOutputStream
import java.io.File
import java.io.IOException
import java.security.SecureRandom
import kotlin.math.max
import kotlin.math.min
import kotlin.random.asKotlinRandom
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import so.cap.kit.Cover
import so.cap.kit.MaskType
import so.cap.kit.PictureMap
import so.cap.kit.PictureScanner
import so.cap.kit.PngReader

class PictureSlice(
    val top: Int,
    val rows: Int,
    val bitmap: Bitmap,
    val packed: ByteArray? = null,
)

class HiddenPicture(val bitmap: Bitmap, val scale: Double)

// Everything the editor and the file need to know about one picture. A picture too large to keep
// whole is kept at half size, with every slice packed next to it for the part being looked at.
class ScreenshotImages(
    val width: Int,
    val height: Int,
    val sample: Int,
    val slices: List<PictureSlice>,
    val map: PictureMap,
    val transparent: Boolean,
) {
    private val covers: Map<MaskType, HiddenPicture> by lazy {
        map.covers(SecureRandom().asKotlinRandom()).mapValues { (_, cover) -> cover.picture() }
    }

    // Shrunk step by step. Taken straight from the full picture, a thumbnail of text is noise.
    val small: PlacedSlice by lazy {
        val target = createBitmap(SMALL_WIDTH, max(1, height * SMALL_WIDTH / width))
        val canvas = Canvas(target)
        val scale = SMALL_WIDTH.toFloat() / width
        for (slice in slices) {
            var times = 0
            while (slice.bitmap.width shr times > SMALL_WIDTH * 2) times++
            val part = slice.bitmap.halved(times)
            val top = slice.top * scale
            canvas.drawBitmap(
                part,
                null,
                RectF(0f, top, SMALL_WIDTH.toFloat(), top + slice.rows * scale),
                Paint(Paint.FILTER_BITMAP_FLAG),
            )
            if (part !== slice.bitmap) part.recycle()
        }
        target.setHasMipMap(true)
        PlacedSlice(target, 0, height)
    }

    private val sharp = mutableStateMapOf<Int, Bitmap>()

    fun cover(type: MaskType): HiddenPicture = covers.getValue(type)

    private var halves: List<PlacedSlice>? by mutableStateOf(null)
    private var halvings = 0

    fun picture(slice: PictureSlice): Bitmap = sharp[slice.top] ?: slice.bitmap

    /** What the screen draws: a halved picture when it stands small enough to need one. */
    fun onScreen(top: Double, bottom: Double): List<PlacedSlice> =
        halves?.filter { it.top < bottom && it.top + it.rows > top }
            ?: slices(top, bottom).map { PlacedSlice(picture(it), it.top, it.rows) }

    // Shrinking to less than half in one go skips whole rows, and text breaks up.
    fun halvings(scale: Float): Int {
        var left = scale * sample
        var times = 0
        while (left > 0f && left < 0.5f) {
            left *= 2
            times++
        }
        return times
    }

    suspend fun halve(times: Int) {
        if (times < halvings) {
            halves = null
            halvings = 0
        }
        if (times == halvings) return
        halves =
            withContext(Dispatchers.Default) {
                slices.map { PlacedSlice(it.bitmap.halved(times), it.top, it.rows) }
            }
        halvings = times
    }

    fun slices(top: Double, bottom: Double): List<PictureSlice> = slices.filter {
        it.top < bottom && it.top + it.rows > top
    }

    suspend fun sharpen(seen: List<PictureSlice>) {
        val wanted = seen.mapTo(HashSet()) { it.top }
        sharp.keys.filterNot { it in wanted }.forEach { sharp.remove(it) }
        for (slice in seen) {
            val packed = slice.packed ?: continue
            if (slice.top in sharp) continue
            val whole =
                withContext(Dispatchers.Default) {
                    BitmapFactory.decodeByteArray(packed, 0, packed.size)
                }
            if (whole != null) sharp[slice.top] = whole
        }
    }

    private fun Bitmap.halved(times: Int): Bitmap {
        var part = this
        repeat(times) {
            val half = part.scale(max(1, part.width / 2), max(1, part.height / 2))
            if (part !== this) part.recycle()
            part = half
        }
        return part
    }

    private fun Cover.picture(): HiddenPicture =
        HiddenPicture(Bitmap.createBitmap(pixels, width, height, Bitmap.Config.ARGB_8888), scale)

    companion object {
        const val SLICE_ROWS = 1024
        private const val SMALL_WIDTH = 240
        private const val WHOLE_PIXELS = 12_000_000
        private const val WHOLE_EDGE = 4096
        private const val STRIP_ROWS = 128
        private const val PACKED_QUALITY = 95

        fun of(bitmap: Bitmap): ScreenshotImages {
            val scanner = PictureScanner(bitmap.width, bitmap.height)
            val pixels = IntArray(bitmap.width * STRIP_ROWS)
            var alpha = 0xFF
            var top = 0
            while (top < bitmap.height) {
                val rows = min(STRIP_ROWS, bitmap.height - top)
                bitmap.getPixels(pixels, 0, bitmap.width, 0, top, bitmap.width, rows)
                if (bitmap.hasAlpha()) alpha = alpha and opacity(pixels, rows * bitmap.width)
                scanner.add(pixels, rows)
                top += rows
            }
            bitmap.setHasMipMap(true)
            return ScreenshotImages(
                bitmap.width,
                bitmap.height,
                1,
                listOf(PictureSlice(0, bitmap.height, bitmap)),
                scanner.finish(),
                alpha != 0xFF,
            )
        }

        /** [seen] has the picture as soon as it is read, before Cap has looked through it. */
        fun open(file: File, seen: (Bitmap) -> Unit = {}): ScreenshotImages? {
            val size = BitmapFactory.Options().apply { inJustDecodeBounds = true }
            BitmapFactory.decodeFile(file.path, size)
            if (size.outWidth <= 0 || size.outHeight <= 0) return null
            val pixels = size.outWidth.toLong() * size.outHeight
            if (pixels <= WHOLE_PIXELS && max(size.outWidth, size.outHeight) <= WHOLE_EDGE)
                return BitmapFactory.decodeFile(file.path)?.let {
                    it.setHasMipMap(true)
                    seen(it)
                    of(it)
                }
            return try {
                PngReader.open(file.inputStream().buffered())?.use(::stream)
            } catch (_: IOException) {
                null
            }
        }

        private fun stream(reader: PngReader): ScreenshotImages {
            val width = reader.width
            val height = reader.height
            val sample =
                if (width.toLong() * height <= WHOLE_PIXELS && width <= WHOLE_EDGE) 1 else 2
            val scanner = PictureScanner(width, height)
            val slices = mutableListOf<PictureSlice>()
            val pixels = IntArray(width * STRIP_ROWS)
            var alpha = 0xFF
            var top = 0
            while (top < height) {
                val rows = min(SLICE_ROWS, height - top)
                val whole = createBitmap(width, rows)
                var filled = 0
                while (filled < rows) {
                    val read = reader.read(pixels, min(STRIP_ROWS, rows - filled))
                    if (read == 0) throw IOException("The picture ended early")
                    alpha = alpha and opacity(pixels, read * width)
                    scanner.add(pixels, read)
                    whole.setPixels(pixels, 0, width, 0, filled, width, read)
                    filled += read
                }
                slices +=
                    if (sample == 1) PictureSlice(top, rows, whole.apply { setHasMipMap(true) })
                    else reduced(whole, top, rows, sample)
                top += rows
            }
            return ScreenshotImages(
                width,
                height,
                sample,
                slices,
                scanner.finish(),
                alpha != 0xFF,
            )
        }

        private fun reduced(whole: Bitmap, top: Int, rows: Int, sample: Int): PictureSlice {
            val packed =
                ByteArrayOutputStream().also {
                    whole.compress(Bitmap.CompressFormat.JPEG, PACKED_QUALITY, it)
                }
            val small = whole.scale(max(1, whole.width / sample), max(1, rows / sample))
            whole.recycle()
            small.setHasMipMap(true)
            return PictureSlice(top, rows, small, packed.toByteArray())
        }

        private fun opacity(pixels: IntArray, count: Int): Int {
            var alpha = -1
            for (index in 0 until count) alpha = alpha and pixels[index]
            return alpha ushr 24
        }
    }
}
