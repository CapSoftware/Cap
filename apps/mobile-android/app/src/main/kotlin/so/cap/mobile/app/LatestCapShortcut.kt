package so.cap.mobile.app

import android.content.Context
import android.content.Intent
import android.content.pm.ShortcutInfo
import android.content.pm.ShortcutManager
import android.graphics.Bitmap
import android.graphics.BitmapShader
import android.graphics.Canvas
import android.graphics.Matrix
import android.graphics.Paint
import android.graphics.Rect
import android.graphics.Shader
import android.graphics.drawable.Icon
import androidx.core.graphics.createBitmap
import androidx.core.graphics.scale
import androidx.core.net.toUri
import kotlin.math.max
import kotlin.math.min
import kotlin.math.roundToInt
import so.cap.kit.CapId
import so.cap.kit.CapSummary
import so.cap.mobile.MainActivity
import so.cap.mobile.R

private const val ID = "latest"

internal fun publishLatestCap(context: Context, cap: CapSummary, cover: Bitmap?) {
    val id = CapId.parse(cap.id) ?: return
    val icon =
        if (cover == null) Icon.createWithResource(context, R.mipmap.ic_launcher)
        else Icon.createWithAdaptiveBitmap(cover.inRing(context.resources.displayMetrics.density))
    val title = cap.title.ifBlank { context.getString(R.string.shortcut_latest) }
    context
        .getSystemService(ShortcutManager::class.java)
        .addDynamicShortcuts(
            listOf(
                ShortcutInfo.Builder(context, ID)
                    .setShortLabel(title)
                    .setLongLabel(title)
                    .setIcon(icon)
                    .setIntent(
                        Intent(
                            Intent.ACTION_VIEW,
                            capLink(id).toUri(),
                            context,
                            MainActivity::class.java,
                        )
                    )
                    .build()
            )
        )
}

internal fun forgetShortcuts(context: Context) {
    context.getSystemService(ShortcutManager::class.java).removeAllDynamicShortcuts()
}

// Launchers cut the icon to a shape of their own, and a page that is white at the top would be a
// blank disc. Inside Cap's ring it keeps its edge, on any wallpaper and in any shape.
private fun Bitmap.inRing(density: Float): Bitmap {
    val size = (ICON_DP * density).roundToInt()
    val middle = size / 2f
    val icon = createBitmap(size, size)
    val canvas = Canvas(icon)
    val paint = Paint(Paint.ANTI_ALIAS_FLAG or Paint.FILTER_BITMAP_FLAG)
    canvas.drawColor(RING)
    paint.color = RING_INSIDE
    canvas.drawCircle(middle, middle, INSIDE_DP * density, paint)
    val part = busiestSquare()
    val radius = PICTURE_DP * density
    val scale = radius * 2 / part.width()
    paint.shader =
        BitmapShader(this, Shader.TileMode.CLAMP, Shader.TileMode.CLAMP).apply {
            setLocalMatrix(
                Matrix().apply {
                    setScale(scale, scale)
                    postTranslate(
                        middle - radius - part.left * scale,
                        middle - radius - part.top * scale,
                    )
                }
            )
        }
    canvas.drawCircle(middle, middle, radius, paint)
    return icon
}

private fun Bitmap.busiestSquare(): Rect {
    val side = min(width, height)
    val grain = side.toFloat() / GRAIN
    val small = scale((width / grain).roundToInt(), (height / grain).roundToInt())
    val pixels = IntArray(small.width * small.height)
    small.getPixels(pixels, 0, small.width, 0, 0, small.width, small.height)
    val along = (busiest(pixels, small.width, small.height) * grain).roundToInt()
    return if (width > height) {
        Rect(0, 0, side, side).apply { offset(along.coerceAtMost(width - side), 0) }
    } else {
        Rect(0, 0, side, side).apply { offset(0, along.coerceAtMost(height - side)) }
    }
}

/** How far along its longer side a picture's square with the most contrast starts. */
internal fun busiest(pixels: IntArray, width: Int, height: Int): Int {
    val side = min(width, height)
    fun contrast(along: Int): Double {
        val left = if (width > height) along else 0
        val top = if (width > height) 0 else along
        var sum = 0.0
        var squares = 0.0
        for (y in top until top + side) {
            for (x in left until left + side) {
                val pixel = pixels[y * width + x]
                val light =
                    ((pixel shr 16 and 0xFF) * 3 + (pixel shr 8 and 0xFF) * 6 + (pixel and 0xFF)) /
                        10.0
                sum += light
                squares += light * light
            }
        }
        val count = side * side
        return squares / count - (sum / count) * (sum / count)
    }
    return (0..max(width, height) - side).maxBy(::contrast)
}

private const val GRAIN = 16
private const val ICON_DP = 108
private const val INSIDE_DP = 32f
private const val PICTURE_DP = 29.5f
private const val RING = 0xFF4785FF.toInt()
private const val RING_INSIDE = 0xFFADC9FF.toInt()
