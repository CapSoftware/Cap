package so.cap.mobile.features.auth

import android.graphics.BlurMaskFilter
import android.graphics.Paint
import androidx.compose.foundation.Image
import androidx.compose.foundation.ScrollState
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.size
import androidx.compose.material3.MaterialTheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.draw.drawWithCache
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.FilterQuality
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.luminance
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import androidx.core.graphics.createBitmap
import kotlin.math.ceil
import kotlin.math.roundToInt
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapColorTokens

internal class SkyPuff(
    val x: Float,
    val y: Float,
    val width: Float,
    val height: Float,
    val color: Int = CLOUD_WHITE,
    val rounded: Boolean = true,
)

internal class SkyCloud(
    val left: Float,
    val top: Float,
    val blur: Float,
    val puffs: List<SkyPuff>,
    val alpha: Float = 1f,
    val meetsLightPage: Boolean = false,
)

internal class SkyScene(
    val width: Float,
    val height: Float,
    val skyStop: Float,
    val paleStop: Float,
    val ringCentreY: Float,
    val ringRadii: List<Float>,
    val clouds: List<SkyCloud>,
    val fadeFrom: Float,
    val logoTop: Float,
    val logoSize: Float,
)

@Composable
internal fun SkyHero(scene: SkyScene, modifier: Modifier = Modifier, topInset: Dp = 0.dp) {
    val background = MaterialTheme.colorScheme.background
    val lightPage = background.luminance() > LIGHT_PAGE_LUMINANCE
    val clouds = remember(scene, lightPage) { SkyCloudLayer(scene, lightPage) }
    BoxWithConstraints(modifier.clipToBounds().clearAndSetSemantics {}) {
        val sx = maxWidth.value / scene.width
        val sy = (maxHeight - topInset).value / scene.height
        Spacer(
            Modifier.fillMaxSize().drawWithCache {
                val top = topInset.toPx()
                val sceneHeight = size.height - top
                val cloudBitmap = clouds.bitmap(size.width, size.height, top)
                val sky =
                    if (lightPage) {
                        Brush.verticalGradient(
                            0f to CapColorTokens.SkyTop,
                            scene.skyStop to CapColorTokens.Sky,
                            scene.paleStop to CapColorTokens.SkyBottom,
                            1f to CapColorTokens.BackgroundLight,
                            startY = top,
                            endY = size.height,
                        )
                    } else {
                        Brush.verticalGradient(
                            0f to CapColorTokens.SkyTop,
                            scene.skyStop to CapColorTokens.Sky,
                            1f to background,
                            startY = top,
                            endY = size.height,
                        )
                    }
                val fadeTop = top + sceneHeight * scene.fadeFrom
                val fade =
                    Brush.verticalGradient(
                        0f to background.copy(alpha = 0f),
                        1f to background,
                        startY = fadeTop,
                        endY = size.height,
                    )
                val centre =
                    Offset(size.width / 2f, top + scene.ringCentreY / scene.height * sceneHeight)
                val radiusScale = size.width / scene.width
                val stroke = Stroke(1.dp.toPx())
                onDrawBehind {
                    if (top > 0f) drawRect(CapColorTokens.SkyTop, size = Size(size.width, top))
                    drawRect(sky, topLeft = Offset(0f, top), size = Size(size.width, sceneHeight))
                    scene.ringRadii.forEachIndexed { index, radius ->
                        drawCircle(
                            Color.White.copy(alpha = RING_ALPHAS[index]),
                            radius * radiusScale,
                            centre,
                            style = stroke,
                        )
                    }
                    drawImage(
                        cloudBitmap,
                        dstSize = IntSize(size.width.roundToInt(), size.height.roundToInt()),
                        filterQuality = FilterQuality.Low,
                    )
                    drawRect(
                        fade,
                        topLeft = Offset(0f, fadeTop),
                        size = Size(size.width, size.height - fadeTop),
                    )
                }
            }
        )
        val logoSize = scene.logoSize.dp * sx
        Image(
            painter = painterResource(R.drawable.cap_logo_large),
            contentDescription = null,
            modifier =
                Modifier.offset(
                        x = (maxWidth - logoSize) / 2,
                        y = topInset + scene.logoTop.dp * sy,
                    )
                    .size(logoSize),
        )
    }
}

@Composable
internal fun StatusBarScrim(scroll: ScrollState, topInset: Dp, fadeDistance: Dp) {
    if (topInset <= 0.dp) return
    val distance = with(LocalDensity.current) { fadeDistance.toPx() }.coerceAtLeast(1f)
    val background = MaterialTheme.colorScheme.background
    Box(
        Modifier.fillMaxWidth()
            .height(topInset)
            .graphicsLayer { alpha = (scroll.value / distance).coerceIn(0f, 1f) }
            .background(background)
    )
}

private class SkyCloudLayer(private val scene: SkyScene, private val lightPage: Boolean) {
    private var key: IntOffset? = null
    private var keyTop = -1
    private var cached: ImageBitmap? = null

    fun bitmap(width: Float, height: Float, top: Float): ImageBitmap {
        val bitmapWidth = ceil(width * BITMAP_SCALE).toInt().coerceAtLeast(1)
        val bitmapHeight = ceil(height * BITMAP_SCALE).toInt().coerceAtLeast(1)
        val bitmapTop = (top * BITMAP_SCALE).roundToInt()
        val size = IntOffset(bitmapWidth, bitmapHeight)
        cached?.let { if (key == size && keyTop == bitmapTop) return it }
        return render(bitmapWidth, bitmapHeight, bitmapTop).also {
            cached = it
            key = size
            keyTop = bitmapTop
        }
    }

    private fun render(width: Int, height: Int, top: Int): ImageBitmap {
        val bitmap = createBitmap(width, height)
        val canvas = android.graphics.Canvas(bitmap)
        val kx = width / scene.width
        val ky = (height - top) / scene.height
        val paint = Paint(Paint.ANTI_ALIAS_FLAG)
        scene.clouds.forEach { cloud ->
            if (cloud.meetsLightPage && !lightPage) return@forEach
            val sigma = cloud.blur * (kx + ky) / 2f
            paint.maskFilter =
                BlurMaskFilter(
                    ((sigma - SIGMA_OFFSET) / SIGMA_PER_RADIUS).coerceAtLeast(MIN_BLUR_RADIUS),
                    BlurMaskFilter.Blur.NORMAL,
                )
            val layer =
                if (cloud.alpha < 1f) canvas.saveLayerAlpha(null, (cloud.alpha * 255).roundToInt())
                else null
            cloud.puffs.forEach { puff ->
                val left = (cloud.left + puff.x) * kx
                val puffTop = top + (cloud.top + puff.y) * ky
                val right = left + puff.width * kx
                val bottom = puffTop + puff.height * ky
                paint.color = puff.color
                val radius = if (puff.rounded) minOf(right - left, bottom - puffTop) / 2f else 0f
                canvas.drawRoundRect(left, puffTop, right, bottom, radius, radius, paint)
            }
            if (layer != null) canvas.restoreToCount(layer)
        }
        return bitmap.asImageBitmap()
    }
}

// CSS blur() takes a Gaussian sigma; Skia's BlurMaskFilter takes a radius and converts it with
// sigma = 0.57735 * radius + 0.5. Drawing into a software bitmap keeps the result identical on
// every API level and vendor, where RenderEffect blur is missing before API 31 and clips to the
// layer bounds after it.
private const val SIGMA_PER_RADIUS = 0.57735f
private const val SIGMA_OFFSET = 0.5f
private const val MIN_BLUR_RADIUS = 0.5f
private const val BITMAP_SCALE = 0.5f
private const val LIGHT_PAGE_LUMINANCE = 0.5f
private const val CLOUD_WHITE = 0xFFFFFFFF.toInt()
internal const val CLOUD_SHADE = 0xFFE6F4FF.toInt()
internal const val CLOUD_BASE = 0xFFFCFCFC.toInt()
private val RING_ALPHAS = floatArrayOf(0.60f, 0.45f, 0.32f, 0.22f)
