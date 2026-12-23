package so.cap.mobile.services.capture

import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.LinearOutSlowInEasing
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.Image
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.remember
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.RoundRect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.geometry.center
import androidx.compose.ui.geometry.lerp
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.FilterQuality
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.Outline
import androidx.compose.ui.graphics.Shape
import androidx.compose.ui.graphics.TransformOrigin
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp
import androidx.compose.ui.util.lerp
import kotlinx.coroutines.flow.filterNotNull
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch

/**
 * The screen as it was captured, laid exactly over the screen it was captured from. It flashes and
 * then shrinks into the card.
 */
@Composable
internal fun CaptureStage(picture: ImageBitmap, spot: () -> Rect?, onLanded: () -> Unit) {
    val moved = remember { Animatable(0f) }
    val flash = remember { Animatable(0f) }
    LaunchedEffect(Unit) {
        launch {
            flash.animateTo(FLASH, tween(50))
            flash.animateTo(0f, tween(260, easing = LinearOutSlowInEasing))
        }
        snapshotFlow(spot).filterNotNull().first()
        moved.animateTo(1f, spring(dampingRatio = 0.84f, stiffness = 210f, 0.002f))
        onLanded()
    }
    Box(Modifier.fillMaxSize()) {
        Image(
            picture,
            null,
            Modifier.fillMaxSize().graphicsLayer {
                val target = spot() ?: return@graphicsLayer
                val at = moved.value
                val cover = maxOf(target.width / size.width, target.height / size.height)
                val middle = size.center
                val halfWidth = lerp(size.width, target.width / cover, at) / 2
                val halfHeight = lerp(size.height, target.height / cover, at) / 2
                val shown =
                    Rect(
                        middle.x - halfWidth,
                        middle.y - halfHeight,
                        middle.x + halfWidth,
                        middle.y + halfHeight,
                    )
                val scale = lerp(1f, cover, at)
                val centre = lerp(middle, target.center, at)
                transformOrigin = TransformOrigin(0f, 0f)
                scaleX = scale
                scaleY = scale
                translationX = centre.x - middle.x * scale
                translationY = centre.y - middle.y * scale
                shape = Window(shown, PICTURE_RADIUS.toPx() / cover * at.coerceIn(0f, 1f))
                clip = true
                shadowElevation = 12.dp.toPx() / cover * (at * (1f - at) * 4).coerceIn(0f, 1f)
            },
            contentScale = ContentScale.FillBounds,
            filterQuality = FilterQuality.Medium,
        )
        Canvas(Modifier.fillMaxSize()) { drawRect(Color.White, alpha = flash.value) }
    }
}

private class Window(private val shown: Rect, private val radius: Float) : Shape {
    override fun createOutline(
        size: Size,
        layoutDirection: LayoutDirection,
        density: Density,
    ): Outline = Outline.Rounded(RoundRect(shown, CornerRadius(radius)))
}

private const val FLASH = 0.8f
