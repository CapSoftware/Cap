package so.cap.mobile.services.capture

import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.LinearOutSlowInEasing
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.Image
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.remember
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.lerp
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.FilterQuality
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.TransformOrigin
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.flow.filterNotNull
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import so.cap.mobile.designsystem.CapMotion

/**
 * The picture exactly over the part of the screen it was captured from, its [place]. It flashes and
 * then shrinks into the card, which starts to open behind it, [onNear], before it is there.
 */
@Composable
internal fun CaptureStage(
    picture: ImageBitmap,
    place: Rect,
    spot: () -> Rect?,
    onNear: () -> Unit,
    onLanded: () -> Unit,
) {
    val moved = remember { Animatable(0f) }
    val flash = remember { Animatable(0f) }
    LaunchedEffect(Unit) {
        launch {
            flash.animateTo(FLASH, tween(40))
            flash.animateTo(0f, tween(220, easing = LinearOutSlowInEasing))
        }
        snapshotFlow(spot).filterNotNull().first()
        launch {
            snapshotFlow { moved.value > NEAR }.first { it }
            onNear()
        }
        moved.animateTo(1f, CapMotion.smooth(0.004f))
        onLanded()
    }
    Box(Modifier.fillMaxSize()) {
        MovingPicture(picture, place, { spot() ?: place }, { moved.value })
        Canvas(Modifier.fillMaxSize()) { drawRect(Color.White, alpha = flash.value) }
    }
}

/**
 * [picture] on its way between [large], where it has square corners, and [small], where it is in
 * the card: [at] is 0 in the first and 1 in the second.
 */
@Composable
internal fun MovingPicture(
    picture: ImageBitmap,
    large: Rect,
    small: () -> Rect,
    at: () -> Float,
) {
    val density = LocalDensity.current
    Image(
        picture,
        null,
        Modifier.size(with(density) { large.size.toDpSize() }).graphicsLayer {
            val part = at()
            val now = lerp(large, small(), part)
            transformOrigin = TransformOrigin(0f, 0f)
            scaleX = now.width / size.width
            scaleY = now.height / size.height
            translationX = now.left
            translationY = now.top
            shape = RoundedCornerShape(PICTURE_RADIUS.toPx() * part.coerceIn(0f, 1f) / scaleX)
            clip = true
            shadowElevation = 12.dp.toPx() * (part * (1f - part) * 4).coerceIn(0f, 1f)
        },
        contentScale = ContentScale.FillBounds,
        filterQuality = FilterQuality.Medium,
    )
}

private const val FLASH = 0.8f
private const val NEAR = 0.5f
