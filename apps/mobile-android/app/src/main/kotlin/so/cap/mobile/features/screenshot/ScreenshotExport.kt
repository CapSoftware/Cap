package so.cap.mobile.features.screenshot

import android.content.Context
import android.graphics.Bitmap
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Canvas
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.nativeCanvas
import androidx.core.graphics.createBitmap
import java.io.File
import java.io.IOException
import java.io.OutputStream
import java.nio.ByteBuffer
import kotlin.math.floor
import kotlin.math.max
import kotlin.math.min
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Deferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import so.cap.kit.AnnotationType
import so.cap.kit.BackgroundSource
import so.cap.kit.PngReader
import so.cap.kit.PngStrip
import so.cap.kit.PngWriter
import so.cap.kit.ScreenshotProject
import so.cap.mobile.features.studio.exportTextMeasurer

// The file is drawn and packed in strips by several threads and written in order, so a page of any
// length needs the memory of a few strips.
class ScreenshotExport(
    private val context: Context,
    private val project: ScreenshotProject,
    private val images: ScreenshotImages,
    private val source: File?,
) {
    private val geometry = ScreenshotGeometry.exact(project)
    private val wallpaper: ImageBitmap? = project.wallpaper(context)

    val width = geometry.output.width.toInt()
    val height = geometry.output.height.toInt()

    val untouched: Boolean
        get() =
            source != null &&
                project.annotations.isEmpty() &&
                project.visible == project.whole &&
                width == project.width &&
                height == project.height &&
                project.background.rounding == 0.0 &&
                !project.background.device.frame &&
                !(project.background.device.cleanStatusBar && project.statusBar != null)

    private val transparent: Boolean =
        images.transparent && project.background.source == BackgroundSource.None ||
            project.background.source == BackgroundSource.None &&
                (width != project.visible.width.toInt() ||
                    height != project.visible.height.toInt() ||
                    project.background.rounding > 0.0)

    val fitsJpeg: Boolean
        get() = width.toLong() * height <= JPEG_PIXELS

    suspend fun write(file: File, format: ImageFormat) =
        withContext(Dispatchers.Default) {
            when {
                format == ImageFormat.JPEG && fitsJpeg -> jpeg(file)
                untouched -> source!!.copyTo(file, overwrite = true)
                else -> file.outputStream().buffered(1 shl 18).use { png(it) }
            }
            Unit
        }

    private suspend fun png(output: OutputStream) = coroutineScope {
        val writer = PngWriter(output, width, height, transparent)
        val workers = Runtime.getRuntime().availableProcessors().coerceIn(1, MOST_WORKERS)
        val pending = Channel<Deferred<PngStrip>>(workers)
        val strips = (height + STRIP_ROWS - 1) / STRIP_ROWS
        val rows = full()
        launch {
            rows.use {
                for (index in 0 until strips) {
                    val top = index * STRIP_ROWS
                    val strip = Strip(top, min(STRIP_ROWS, height - top), index == strips - 1)
                    val picture = rows?.slices(strip) ?: images.source()
                    pending.send(pack(strip, picture))
                }
            }
            pending.close()
        }
        var written = 0
        for (strip in pending) {
            written++
            writer.write(strip.await(), last = written == strips)
        }
    }

    private fun full(): FullRows? =
        if (images.sample == 1) null else FullRows(checkNotNull(source), images)

    private class Strip(val top: Int, val rows: Int, val last: Boolean)

    private fun CoroutineScope.pack(strip: Strip, picture: PictureSource): Deferred<PngStrip> =
        async {
            val bitmap = createBitmap(width, strip.rows)
            try {
                draw(bitmap, strip.top, picture)
                PngWriter.pack(
                    bytes(bitmap),
                    width,
                    strip.rows,
                    transparent,
                    strip.last,
                    LEVEL,
                )
            } finally {
                bitmap.recycle()
            }
        }

    private fun draw(bitmap: Bitmap, top: Int, picture: PictureSource) {
        val scene =
            ScreenshotScene(
                project,
                images,
                wallpaper,
                exportTextMeasurer(context),
                geometry,
                picture,
            )
        val canvas = Canvas(bitmap.asImageBitmap())
        canvas.translate(0f, -top.toFloat())
        canvas.drawScreenshot(scene.size) {
            with(scene) {
                drawAll(
                    Rect(
                        Offset(0f, top.toFloat()),
                        Size(bitmap.width.toFloat(), bitmap.height.toFloat()),
                    )
                )
            }
        }
    }

    private fun bytes(bitmap: Bitmap): ByteArray {
        val count = bitmap.width * bitmap.height
        if (transparent) {
            val pixels = IntArray(count)
            bitmap.getPixels(pixels, 0, bitmap.width, 0, 0, bitmap.width, bitmap.height)
            val bytes = ByteArray(count * 4)
            var at = 0
            for (pixel in pixels) {
                bytes[at] = (pixel shr 16).toByte()
                bytes[at + 1] = (pixel shr 8).toByte()
                bytes[at + 2] = pixel.toByte()
                bytes[at + 3] = (pixel ushr 24).toByte()
                at += 4
            }
            return bytes
        }
        val drawn = ByteArray(count * 4)
        bitmap.copyPixelsToBuffer(ByteBuffer.wrap(drawn))
        val bytes = ByteArray(count * 3)
        var from = 0
        var to = 0
        while (to < bytes.size) {
            bytes[to] = drawn[from]
            bytes[to + 1] = drawn[from + 1]
            bytes[to + 2] = drawn[from + 2]
            from += 4
            to += 3
        }
        return bytes
    }

    private fun jpeg(file: File) {
        val bitmap = createBitmap(width, height)
        try {
            full().use { rows ->
                var top = 0
                while (top < height) {
                    val strip = Strip(top, min(STRIP_ROWS, height - top), false)
                    val part = createBitmap(width, strip.rows)
                    if (transparent) part.eraseColor(android.graphics.Color.WHITE)
                    draw(part, top, rows?.slices(strip) ?: images.source())
                    Canvas(bitmap.asImageBitmap())
                        .nativeCanvas
                        .drawBitmap(part, 0f, top.toFloat(), null)
                    part.recycle()
                    top += strip.rows
                }
            }
            file.outputStream().use {
                if (!bitmap.compress(Bitmap.CompressFormat.JPEG, JPEG_QUALITY, it))
                    throw IOException("Couldn't write the picture")
            }
        } finally {
            bitmap.recycle()
        }
    }

    // Reads the original from top to bottom once. A magnifier can look at rows outside its strip, so
    // rows are kept for as long as a later strip may still need them.
    private inner class FullRows(file: File, private val images: ScreenshotImages) : AutoCloseable {
        private val reader =
            PngReader.open(file.inputStream().buffered(1 shl 18))
                ?: throw IOException("The picture can't be read again")
        private var kept = emptyList<PlacedSlice>()
        private var read = 0

        fun slices(strip: Strip): PictureSource {
            val shift = geometry.visible.y - geometry.display.y
            var top = strip.top + shift
            var bottom = strip.top + strip.rows + shift
            for (mark in project.annotations) {
                if (mark.type != AnnotationType.MAGNIFIER) continue
                val box = mark.bounds
                if (box.bottom < top || box.y > bottom) continue
                top = min(top, box.y)
                bottom = max(bottom, box.bottom)
            }
            val from = floor(top).toInt() - 1
            kept = kept.filter { it.top + it.rows > from }
            val until = min(images.height, bottom.toInt() + 2)
            while (read < until) kept = kept + next(keep = read + ROWS > from)
            val held = kept
            return { above, below ->
                held.filter { it.top < below && it.top + it.rows > above }
            }
        }

        private fun next(keep: Boolean): List<PlacedSlice> {
            val rows = min(ROWS, images.height - read)
            val pixels = IntArray(images.width * rows)
            var filled = 0
            while (filled < rows) {
                val count = reader.read(pixels, rows - filled)
                if (count == 0) throw IOException("The picture ended early")
                filled += count
            }
            val top = read
            read += rows
            if (!keep) return emptyList()
            val bitmap =
                Bitmap.createBitmap(pixels, images.width, rows, Bitmap.Config.ARGB_8888)
            return listOf(PlacedSlice(bitmap, top, rows))
        }

        override fun close() = reader.close()
    }

    private companion object {
        const val STRIP_ROWS = 256
        const val ROWS = 256
        const val MOST_WORKERS = 4
        const val LEVEL = 3
        const val JPEG_QUALITY = 92
        const val JPEG_PIXELS = 40_000_000L
    }
}
