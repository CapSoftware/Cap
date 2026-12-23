package so.cap.mobile.features.cap

import androidx.compose.animation.ContentTransform
import androidx.compose.animation.core.FiniteAnimationSpec
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.scaleIn
import androidx.compose.animation.scaleOut
import androidx.compose.animation.togetherWith
import androidx.navigation3.ui.NavDisplay
import so.cap.mobile.designsystem.CapMotion

/**
 * How a Cap opens. The picture grows out of its thumbnail as a shared element, so the page itself
 * only fades in around it: a page that slid would carry the picture away from the finger.
 */
internal object ViewerMotion {
    val page: Map<String, Any> =
        NavDisplay.transitionSpec { appear(CapMotion.smooth()) } +
            NavDisplay.popTransitionSpec { leave(CapMotion.smooth(), CapMotion.smooth()) } +
            NavDisplay.predictivePopTransitionSpec { leave(followFinger(), followFinger()) }

    private fun appear(spec: FiniteAnimationSpec<Float>): ContentTransform =
        fadeIn(spec) togetherWith
            fadeOut(CapMotion.smooth(), targetAlpha = COVERED_ALPHA) +
                scaleOut(CapMotion.smooth(), targetScale = COVERED_SCALE)

    private fun leave(
        fade: FiniteAnimationSpec<Float>,
        scale: FiniteAnimationSpec<Float>,
    ): ContentTransform =
        fadeIn(fade, initialAlpha = COVERED_ALPHA) +
            scaleIn(scale, initialScale = COVERED_SCALE) togetherWith fadeOut(fade)

    private fun followFinger(): FiniteAnimationSpec<Float> =
        tween(FOLLOW_MILLIS, easing = LinearEasing)

    private const val COVERED_ALPHA = 0.6f
    private const val COVERED_SCALE = 0.97f
    private const val FOLLOW_MILLIS = 300
}
