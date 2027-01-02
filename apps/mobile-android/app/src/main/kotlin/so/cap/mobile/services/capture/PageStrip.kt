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
    private var top = 0
    private var end = 0
    private var version by mutableIntStateOf(0)

    val screens: Int
        get() = version.let { tiles.size }

    /** How much of the last screen there is so far. */
    val newest: Float
        get() = if (tiles.isEmpty()) 0f else filled(screens - 1).count().toFloat() / tileRows

    fun tile(index: Int): Bitmap? = version.let { tiles[top.floorDiv(tileRows) + index] }

    /** The rows of the tile at [index] that the page reaches. */
    fun filled(index: Int): IntRange {
        val tileTop = version.let { top.floorDiv(tileRows) + index } * tileRows
        return maxOf(top - tileTop, 0) until minOf(end - tileTop, tileRows)
    }

    fun clear() {
        tiles.clear()
        top = 0
        end = 0
        version++
    }

    fun put(rows: SmallRows) {
        var row = rows.top
        val last = rows.top + rows.rows
        while (row < last) {
            val index = row.floorDiv(tileRows)
            val within = row.mod(tileRows)
            val count = minOf(last - row, tileRows - within)
            tiles
                .getOrPut(index) { createBitmap(width, tileRows) }
                .setPixels(rows.pixels, (row - rows.top) * width, width, 0, within, width, count)
            row += count
        }
        top = minOf(top, rows.top)
        end = maxOf(end, last)
        version++
    }
}

/** [shift] is how far the strip has moved along to keep its newest screen in view. */
@Composable
internal fun PageStripView(strip: PageStrip, shift: () -> Float, modifier: Modifier = Modifier) {
    val edge = CapTheme.colors.onCanvas.copy(alpha = 0.12f)
    Canvas(modifier) {
        val gap = TILE_GAP.toPx()
        val radius = CornerRadius(TILE_RADIUS.toPx())
        val tile = Size(size.height * strip.width / strip.tileRows, size.height)
        val scale = tile.height / strip.tileRows
        translate(left = -shift()) {
            for (index in 0 until strip.screens) {
                val left = index * (tile.width + gap)
                if (left + tile.width < shift() || left > shift() + size.width) continue
                val picture = strip.tile(index) ?: continue
                val rows = strip.filled(index)
                val shape =
                    Path().apply {
                        addRoundRect(
                            RoundRect(
                                left,
                                rows.first * scale,
                                left + tile.width,
                                (rows.last + 1) * scale,
                                radius,
                            )
                        )
                    }
                clipPath(shape) {
                    drawImage(
                        picture.asImageBitmap(),
                        dstOffset = IntOffset(left.roundToInt(), 0),
                        dstSize = IntSize(tile.width.roundToInt(), tile.height.roundToInt()),
                        filterQuality = FilterQuality.Medium,
                    )
                }
                drawPath(shape, edge, style = Stroke(1.dp.toPx()))
            }
        }
    }
}

internal val TILE_GAP = 4.dp
internal val TILE_RADIUS = 4.dp
