package so.cap.mobile.designsystem

import androidx.compose.animation.core.EaseInOut
import androidx.compose.animation.core.EaseOut
import androidx.compose.animation.core.FiniteAnimationSpec
import androidx.compose.animation.core.InfiniteRepeatableSpec
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.foundation.background
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Shapes
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.ReadOnlyComposable
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import kotlin.math.PI

object CapTheme {
    val spacing = 16.dp
    val cardRadius = 22.dp
    val thumbnailRadius = 18.dp
    val controlRadius = 14.dp

    val colors: CapColors
        @Composable @ReadOnlyComposable get() = LocalCapColors.current
}

object CapMotion {
    const val PRESSED_SCALE = 0.98f
    const val SHIMMER_DIM_ALPHA = 0.55f
    const val IMAGE_FADE_MILLIS = 200

    val shimmer: InfiniteRepeatableSpec<Float> =
        infiniteRepeatable(tween(900, easing = EaseInOut), RepeatMode.Reverse)

    fun <T> press(): FiniteAnimationSpec<T> = durationSpring(seconds = 0.18, bounce = 0.15)

    fun <T> focus(): FiniteAnimationSpec<T> = durationSpring(seconds = 0.15, bounce = 0.15)

    fun <T> signInStep(): FiniteAnimationSpec<T> = durationSpring(seconds = 0.4, bounce = 0.15)

    fun <T> toastEnter(): FiniteAnimationSpec<T> = durationSpring(seconds = 0.35, bounce = 0.25)

    fun <T> toastExit(): FiniteAnimationSpec<T> = tween(250, easing = EaseOut)

    private fun <T> durationSpring(seconds: Double, bounce: Double): FiniteAnimationSpec<T> {
        val angularFrequency = 2 * PI / seconds
        return spring(
            dampingRatio = (1 - bounce).toFloat(),
            stiffness = (angularFrequency * angularFrequency).toFloat(),
        )
    }
}

private val CapShapes =
    Shapes(
        small = RoundedCornerShape(CapTheme.controlRadius),
        medium = RoundedCornerShape(CapTheme.thumbnailRadius),
        large = RoundedCornerShape(CapTheme.cardRadius),
    )

@Composable
fun Modifier.capCardBackground(): Modifier =
    background(
        MaterialTheme.colorScheme.surfaceContainer,
        RoundedCornerShape(CapTheme.cardRadius),
    )

@Composable
fun CapTheme(darkTheme: Boolean = isSystemInDarkTheme(), content: @Composable () -> Unit) {
    CompositionLocalProvider(
        LocalCapColors provides if (darkTheme) DarkCapColors else LightCapColors
    ) {
        MaterialTheme(
            colorScheme = if (darkTheme) DarkColorScheme else LightColorScheme,
            typography = CapMaterialTypography,
            shapes = CapShapes,
            content = content,
        )
    }
}
