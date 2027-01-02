package so.cap.mobile.designsystem

import androidx.compose.animation.core.FiniteAnimationSpec
import androidx.compose.animation.core.InfiniteRepeatableSpec
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.SpringSpec
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.material3.ExperimentalMaterial3ExpressiveApi
import androidx.compose.material3.MotionScheme

object CapMotion {
    const val PRESSED_ALPHA = 0.72f
    const val SHIMMER_DIM_ALPHA = 0.55f
    const val IMAGE_FADE_MILLIS = 160

    val shimmer: InfiniteRepeatableSpec<Float> =
        infiniteRepeatable(tween(900, easing = LinearEasing), RepeatMode.Reverse)

    fun <T> snappy(visibilityThreshold: T? = null): SpringSpec<T> =
        spring(dampingRatio = 0.9f, stiffness = 900f, visibilityThreshold)

    fun <T> smooth(visibilityThreshold: T? = null): SpringSpec<T> =
        spring(dampingRatio = 0.95f, stiffness = 420f, visibilityThreshold)

    fun <T> gentle(visibilityThreshold: T? = null): SpringSpec<T> =
        spring(dampingRatio = 1f, stiffness = 240f, visibilityThreshold)

    fun <T> bouncy(visibilityThreshold: T? = null): SpringSpec<T> =
        spring(dampingRatio = 0.6f, stiffness = 480f, visibilityThreshold)

    fun <T> fade(): SpringSpec<T> = spring(dampingRatio = 1f, stiffness = 1600f)
}

@OptIn(ExperimentalMaterial3ExpressiveApi::class)
internal object CapMotionScheme : MotionScheme {
    override fun <T> defaultSpatialSpec(): FiniteAnimationSpec<T> = CapMotion.smooth()

    override fun <T> fastSpatialSpec(): FiniteAnimationSpec<T> = CapMotion.snappy()

    override fun <T> slowSpatialSpec(): FiniteAnimationSpec<T> = CapMotion.gentle()

    override fun <T> defaultEffectsSpec(): FiniteAnimationSpec<T> = CapMotion.fade()

    override fun <T> fastEffectsSpec(): FiniteAnimationSpec<T> = CapMotion.fade()

    override fun <T> slowEffectsSpec(): FiniteAnimationSpec<T> = CapMotion.fade()
}
