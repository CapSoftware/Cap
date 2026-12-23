package so.cap.mobile.features.studio

import android.graphics.BlurMaskFilter
import android.graphics.LinearGradient
import android.graphics.Paint
import android.graphics.Shader
import android.util.LruCache
import androidx.annotation.DrawableRes
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.FilterQuality
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.ShaderBrush
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import androidx.core.graphics.createBitmap
import kotlin.math.PI
import kotlin.math.abs
import kotlin.math.cos
import kotlin.math.log2
import kotlin.math.pow
import kotlin.math.roundToInt
import kotlin.math.sin
import so.cap.kit.BackgroundSource
import so.cap.kit.Studio
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapWallpaperColors

enum class SkyClouds {
    NONE,
    STUDIO,
    SCREENSHOT,
}

enum class DesignWallpaper(val id: String) {
    Sky(Studio.SKY_WALLPAPER_ID),
    Dusk(Studio.DUSK_WALLPAPER_ID),
    Paper(Studio.PAPER_WALLPAPER_ID),
    Ink(Studio.INK_WALLPAPER_ID),
    Mint(Studio.MINT_WALLPAPER_ID),
    Sand(Studio.SAND_WALLPAPER_ID);

    companion object {
        fun of(id: String): DesignWallpaper? = entries.firstOrNull { it.id == id }
    }
}

fun DrawScope.drawBackground(
    source: BackgroundSource,
    wallpaper: ImageBitmap?,
    clouds: SkyClouds = SkyClouds.STUDIO,
) {
    when (source) {
        BackgroundSource.None -> Unit
        is BackgroundSource.Color -> drawRect(Color(source.value.argb))
        is BackgroundSource.Gradient -> drawRect(gradientBrush(source))
        is BackgroundSource.Wallpaper -> {
            val design = DesignWallpaper.of(source.id)
            if (design != null) {
                drawDesignWallpaper(design, clouds)
                return
            }
            if (wallpaper == null) {
                drawRect(Color.Black)
                return
            }
            val scale = maxOf(size.width / wallpaper.width, size.height / wallpaper.height)
            val drawn =
                IntSize(
                    (wallpaper.width * scale).roundToInt(),
                    (wallpaper.height * scale).roundToInt(),
                )
            drawImage(
                wallpaper,
                dstOffset =
                    IntOffset(
                        ((size.width - drawn.width) / 2).roundToInt(),
                        ((size.height - drawn.height) / 2).roundToInt(),
                    ),
                dstSize = drawn,
            )
        }
    }
}

fun gradientBrush(source: BackgroundSource.Gradient): Brush =
    object : ShaderBrush() {
        override fun createShader(size: Size): Shader {
            val radians = source.angle * PI / 180
            val direction = Offset(sin(radians).toFloat(), -cos(radians).toFloat())
            val length = abs(size.width * direction.x) + abs(size.height * direction.y)
            val centre = Offset(size.width / 2, size.height / 2)
            val start = centre - direction * (length / 2)
            val end = centre + direction * (length / 2)
            return LinearGradient(
                start.x,
                start.y,
                end.x,
                end.y,
                intArrayOf(source.from.argb, source.to.argb),
                null,
                Shader.TileMode.CLAMP,
            )
        }
    }

fun DrawScope.drawDesignWallpaperSwatch(wallpaper: DesignWallpaper) {
    when (wallpaper) {
        DesignWallpaper.Sky -> drawRect(CapWallpaperColors.skySwatchBrush)
        DesignWallpaper.Dusk -> drawRect(CapWallpaperColors.duskSwatchBrush)
        DesignWallpaper.Paper -> drawRect(CapWallpaperColors.paper)
        DesignWallpaper.Ink -> {
            drawRect(CapWallpaperColors.ink)
            drawRect(CapWallpaperColors.inkBorder, style = Stroke(1.dp.toPx()))
        }
        DesignWallpaper.Mint -> drawRect(CapWallpaperColors.mint)
        DesignWallpaper.Sand -> drawRect(CapWallpaperColors.sand)
    }
}

private fun DrawScope.drawDesignWallpaper(wallpaper: DesignWallpaper, clouds: SkyClouds) {
    when (wallpaper) {
        DesignWallpaper.Sky -> {
            drawRect(
                Brush.verticalGradient(
                    colorStops =
                        arrayOf(
                            0.0f to CapWallpaperColors.sky[0],
                            0.48f to CapWallpaperColors.sky[1],
                            1.0f to CapWallpaperColors.sky[2],
                        ),
                    startY = 0f,
                    endY = size.height,
                )
            )
            if (clouds != SkyClouds.NONE && size.width >= 1f && size.height >= 1f) {
                drawImage(
                    SkyCloudBitmaps.get(size.width / size.height, clouds),
                    dstSize = IntSize(size.width.roundToInt(), size.height.roundToInt()),
                    filterQuality = FilterQuality.Medium,
                )
            }
        }
        DesignWallpaper.Dusk ->
            drawRect(
                Brush.verticalGradient(
                    colors = CapWallpaperColors.duskSwatch,
                    startY = 0f,
                    endY = size.height,
                )
            )
        DesignWallpaper.Paper -> drawRect(CapWallpaperColors.paper)
        DesignWallpaper.Ink -> drawRect(CapWallpaperColors.ink)
        DesignWallpaper.Mint -> drawRect(CapWallpaperColors.mint)
        DesignWallpaper.Sand -> drawRect(CapWallpaperColors.sand)
    }
}

/**
 * The clouds are soft, so one small picture per shape serves every size. A picture that is being
 * resized would otherwise blur them again for each frame.
 */
private object SkyCloudBitmaps {
    private const val LONG_EDGE = 640
    private const val SHAPES_PER_DOUBLING = 12
    private val cache = LruCache<Key, ImageBitmap>(12)

    fun get(shape: Float, clouds: SkyClouds): ImageBitmap {
        val key = Key((log2(shape) * SHAPES_PER_DOUBLING).roundToInt(), clouds)
        return cache.get(key) ?: render(key).also { cache.put(key, it) }
    }

    private fun render(key: Key): ImageBitmap {
        val shape = 2f.pow(key.shape / SHAPES_PER_DOUBLING.toFloat())
        val width = LONG_EDGE * minOf(1f, shape)
        val height = LONG_EDGE / maxOf(1f, shape)
        return render(
            width.roundToInt().coerceAtLeast(1),
            height.roundToInt().coerceAtLeast(1),
            key.clouds,
        )
    }

    private fun render(width: Int, height: Int, clouds: SkyClouds): ImageBitmap {
        val bitmap = createBitmap(width, height)
        val canvas = android.graphics.Canvas(bitmap)
        val paint =
            Paint(Paint.ANTI_ALIAS_FLAG).apply {
                color = android.graphics.Color.WHITE
                maskFilter =
                    BlurMaskFilter(
                        (5f * width / DESIGN_WIDTH).coerceAtLeast(1f),
                        BlurMaskFilter.Blur.NORMAL,
                    )
            }

        fun capsule(left: Float, top: Float, width: Float, height: Float) {
            canvas.drawRoundRect(
                left,
                top,
                left + width,
                top + height,
                height / 2,
                height / 2,
                paint,
            )
        }

        paint.alpha = 255
        run {
            val left = -36f / DESIGN_WIDTH * width
            val top = 236f / DESIGN_HEIGHT * height
            val cloudWidth = 140f / DESIGN_WIDTH * width
            val cloudHeight = 70f / DESIGN_HEIGHT * height
            capsule(
                left,
                top + 34f / 70f * cloudHeight,
                cloudWidth,
                36f / 70f * cloudHeight,
            )
            canvas.drawOval(
                left + 40f / 140f * cloudWidth,
                top,
                left + 106f / 140f * cloudWidth,
                top + 66f / 70f * cloudHeight,
                paint,
            )
        }

        if (clouds == SkyClouds.STUDIO) {
            paint.alpha = (255 * 0.9f).roundToInt()
            val left = 120f / DESIGN_WIDTH * width
            val top = 40f / DESIGN_HEIGHT * height
            val cloudWidth = 110f / DESIGN_WIDTH * width
            val cloudHeight = 50f / DESIGN_HEIGHT * height
            capsule(
                left,
                top + 24f / 50f * cloudHeight,
                cloudWidth,
                26f / 50f * cloudHeight,
            )
            canvas.drawOval(
                left + 26f / 110f * cloudWidth,
                top,
                left + 74f / 110f * cloudWidth,
                top + 46f / 50f * cloudHeight,
                paint,
            )
        }
        return bitmap.asImageBitmap()
    }

    private data class Key(val shape: Int, val clouds: SkyClouds)

    private const val DESIGN_WIDTH = 194f
    private const val DESIGN_HEIGHT = 344f
}

enum class Wallpaper(val id: String, @DrawableRes val image: Int, @DrawableRes val thumbnail: Int) {
    Blue1("blue/1", R.drawable.wallpaper_blue_1, R.drawable.wallpaper_blue_1_thumbnail),
    Blue3("blue/3", R.drawable.wallpaper_blue_3, R.drawable.wallpaper_blue_3_thumbnail),
    Purple2("purple/2", R.drawable.wallpaper_purple_2, R.drawable.wallpaper_purple_2_thumbnail),
    Purple5("purple/5", R.drawable.wallpaper_purple_5, R.drawable.wallpaper_purple_5_thumbnail),
    Orange1("orange/1", R.drawable.wallpaper_orange_1, R.drawable.wallpaper_orange_1_thumbnail),
    Orange4("orange/4", R.drawable.wallpaper_orange_4, R.drawable.wallpaper_orange_4_thumbnail),
    Dark2("dark/2", R.drawable.wallpaper_dark_2, R.drawable.wallpaper_dark_2_thumbnail),
    Dark5("dark/5", R.drawable.wallpaper_dark_5, R.drawable.wallpaper_dark_5_thumbnail);

    companion object {
        fun of(id: String): Wallpaper? = entries.firstOrNull { it.id == id }
    }
}
