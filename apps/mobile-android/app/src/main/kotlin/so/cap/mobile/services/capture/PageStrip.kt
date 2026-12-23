package so.cap.mobile.services.capture

import android.graphics.Bitmap
import androidx.compose.foundation.Canvas
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.RoundRect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.FilterQuality
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.clipPath
import androidx.compose.ui.graphics.drawscope.translate
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import androidx.core.graphics.createBitmap
import kotlin.math.roundToInt
import so.cap.mobile.designsystem.CapTheme

/** Part of the page, small: [pixels] are [rows] rows from small row [top] down. */
internal class SmallRows(val top: Int, val rows: Int, val pixels: IntArray)

/** The page so far as a row of small screens, each one [tileRows] rows of [width] pixels. */
@Stable
internal class PageStrip(val width: Int, val tileRows: Int) {
    private val tiles = sortedMapOf<Int, Bitmap>()
    private var version by mutableIntStateOf(0)

    val screens: Int
        get() = version.let { if (tiles.isEmpty()) 0 else tiles.lastKey() - tiles.firstKey() + 1 }

    val first: Int
        get() = if (tiles.isEmpty()) 0 else tiles.firstKey()

    fun tile(index: Int): Bitmap? = tiles[first + index]

    fun clear() {
        tiles.clear()
        version++
    }

    fun put(rows: SmallRows) {
        var row = rows.top
        val end = rows.top + rows.rows
        while (row < end) {
            val index = row.floorDiv(tileRows)
            val within = row.mod(tileRows)
            val count = minOf(end - row, tileRows - within)
            tiles
                .getOrPut(index) { createBitmap(width, tileRows) }
                .setPixels(rows.pixels, (row - rows.top) * width, width, 0, within, width, count)
            row += count
        }
        version++
    }
}

/** [shift] is how far the strip has moved along to keep its newest screen in view. */
@Composable
internal fun PageStripView(strip: PageStrip, shift: () -> Float, modifier: Modifier = Modifier) {
    val colors = CapTheme.colors
    Canvas(modifier) {
        val gap = TILE_GAP.toPx()
        val radius = CornerRadius(5.dp.toPx())
        val tile = Size(size.height * strip.width / strip.tileRows, size.height)
        translate(left = -shift()) {
            for (index in 0 until maxOf(1, strip.screens)) {
                val left = index * (tile.width + gap)
                if (left + tile.width < shift() || left > shift() + size.width) continue
                val shape =
                    Path().apply {
                        addRoundRect(RoundRect(left, 0f, left + tile.width, tile.height, radius))
                    }
                drawPath(shape, colors.quietFill)
                strip.tile(index)?.let {
                    clipPath(shape) {
                        drawImage(
                            it.asImageBitmap(),
                            dstOffset = IntOffset(left.roundToInt(), 0),
                            dstSize = IntSize(tile.width.roundToInt(), tile.height.roundToInt()),
                            filterQuality = FilterQuality.Medium,
                        )
                    }
                }
                drawPath(
                    shape,
                    colors.onCanvas.copy(alpha = 0.12f),
                    style = Stroke(1.dp.toPx()),
                )
            }
        }
    }
}

internal val TILE_GAP = 4.dp
