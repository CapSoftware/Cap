package so.cap.mobile.features.auth

import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.EaseOut
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Image
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.ui.Modifier
import androidx.compose.ui.MotionDurationScale
import androidx.compose.ui.draw.dropShadow
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.shadow.Shadow
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.unit.DpOffset
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.min
import so.cap.mobile.R

private const val FADE_MILLIS = 450
private const val LOGO_UNITS = 40f
private const val WORDMARK_START_UNITS = 44f
private const val WORDMARK_WIDTH_UNITS = 60f
private const val INK_CENTRE_UNITS = 50.25f
private val logoShadow = Color(red = 0.1f, green = 0.27f, blue = 0.75f, alpha = 0.18f)

@Composable
fun SignInHero(modifier: Modifier = Modifier) {
    val reduceMotion =
        rememberCoroutineScope().coroutineContext[MotionDurationScale]?.scaleFactor == 0f
    val visibility = remember { Animatable(if (reduceMotion) 1f else 0f) }
    LaunchedEffect(Unit) { visibility.animateTo(1f, tween(FADE_MILLIS, easing = EaseOut)) }

    BoxWithConstraints(
        modifier.clearAndSetSemantics {}.graphicsLayer { alpha = visibility.value }
    ) {
        val unit = min(72.dp, min(maxHeight * 0.42f, maxWidth * 0.2f)) / LOGO_UNITS
        val left = maxWidth / 2 - unit * INK_CENTRE_UNITS
        val top = maxHeight / 2 - unit * (LOGO_UNITS / 2)
        val logo = unit * LOGO_UNITS
        Image(
            painter = painterResource(R.drawable.cap_wordmark),
            contentDescription = null,
            modifier =
                Modifier.offset(left + unit * WORDMARK_START_UNITS, top)
                    .size(unit * WORDMARK_WIDTH_UNITS, logo),
        )
        Image(
            painter = painterResource(R.drawable.cap_logo_large),
            contentDescription = null,
            modifier =
                Modifier.offset(left, top)
                    .size(logo)
                    .dropShadow(
                        RoundedCornerShape(percent = 39),
                        Shadow(
                            radius = logo * 0.12f,
                            color = logoShadow,
                            offset = DpOffset(0.dp, logo * 0.05f),
                        ),
                    ),
        )
    }
}
