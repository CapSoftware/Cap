package so.cap.mobile.designsystem

import androidx.annotation.DrawableRes
import androidx.compose.animation.core.CubicBezierEasing
import androidx.compose.animation.core.Easing
import androidx.compose.animation.core.FiniteAnimationSpec
import androidx.compose.animation.core.InfiniteRepeatableSpec
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.tween
import androidx.compose.foundation.LocalIndication
import androidx.compose.foundation.background
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Shapes
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.ReadOnlyComposable
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.dropShadow
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Shape
import androidx.compose.ui.graphics.shadow.Shadow
import androidx.compose.ui.unit.DpOffset
import androidx.compose.ui.unit.dp
import so.cap.mobile.R

object CapTheme {
    val spacing = 16.dp
    val pageMargin = 24.dp
    val compactMargin = 20.dp
    val touchTarget = 48.dp
    val focusStroke = 3.dp
    val focusGap = 4.dp
    val actionRadius = 16.dp
    val hairline = 1.dp
    val cardRadius = 12.dp
    val thumbnailRadius = 12.dp
    val controlRadius = 12.dp
    val sheetRadius = 12.dp
    val pillRadius = 999.dp
    val tinyRadius = 3.dp
    val sampleRadius = 9.dp
    val framedSampleRadius = 15.dp
    val systemCardRadius = 28.dp

    val colors: CapColors
        @Composable @ReadOnlyComposable get() = LocalCapColors.current

    val isDark: Boolean
        @Composable @ReadOnlyComposable get() = colors === DarkCapColors

    @get:DrawableRes
    val lockup: Int
        @Composable
        @ReadOnlyComposable
        get() = if (isDark) R.drawable.cap_lockup_reversed else R.drawable.cap_lockup_positive
}

object CapEasing {
    val emphasized: Easing = CubicBezierEasing(0.16f, 1f, 0.3f, 1f)
    val springLike: Easing = CubicBezierEasing(0.34f, 1.56f, 0.64f, 1f)
    val linear: Easing = LinearEasing
}

object CapMotion {
    const val PRESSED_SCALE = 0.98f
    const val PRESSED_ALPHA = 0.5f
    const val SHIMMER_DIM_ALPHA = 0.55f
    const val IMAGE_FADE_MILLIS = 200
    const val TICK_MILLIS = 160
    const val COLOR_MILLIS = 200
    const val MEDIUM_MILLIS = 300
    const val PANEL_MILLIS = 500

    val shimmer: InfiniteRepeatableSpec<Float> =
        infiniteRepeatable(tween(PANEL_MILLIS, easing = CapEasing.emphasized), RepeatMode.Reverse)

    fun <T> tick(): FiniteAnimationSpec<T> = tween(TICK_MILLIS, easing = CapEasing.linear)

    fun <T> colour(): FiniteAnimationSpec<T> = tween(COLOR_MILLIS, easing = CapEasing.linear)

    fun <T> panel(): FiniteAnimationSpec<T> = tween(PANEL_MILLIS, easing = CapEasing.emphasized)

    fun <T> morph(): FiniteAnimationSpec<T> = tween(PANEL_MILLIS, easing = CapEasing.springLike)

    fun <T> medium(): FiniteAnimationSpec<T> = tween(MEDIUM_MILLIS, easing = CapEasing.emphasized)

    fun <T> press(): FiniteAnimationSpec<T> = tick()

    fun <T> focus(): FiniteAnimationSpec<T> = colour()

    fun <T> signInStep(): FiniteAnimationSpec<T> = medium()

    fun <T> toastEnter(): FiniteAnimationSpec<T> =
        tween(MEDIUM_MILLIS, easing = CapEasing.springLike)

    fun <T> toastExit(): FiniteAnimationSpec<T> = tween(TICK_MILLIS, easing = CapEasing.linear)
}

object CapElevation {
    val floatingLarge =
        Shadow(
            radius = 32.dp,
            color = Color.Black,
            offset = DpOffset(0.dp, 12.dp),
            alpha = 0.30f,
        )
    val floatingSmall =
        Shadow(
            radius = 8.dp,
            color = Color.Black,
            offset = DpOffset(0.dp, 2.dp),
            alpha = 0.20f,
        )
}

fun Modifier.capFloatingShadow(shape: Shape): Modifier =
    dropShadow(shape, CapElevation.floatingLarge).dropShadow(shape, CapElevation.floatingSmall)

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
    val colors = if (darkTheme) DarkCapColors else LightCapColors
    CompositionLocalProvider(LocalCapColors provides colors) {
        MaterialTheme(
            colorScheme = if (darkTheme) DarkColorScheme else LightColorScheme,
            typography = CapMaterialTypography,
            shapes = CapShapes,
        ) {
            val indication = remember(colors.focus) { CapPressIndication(colors.focus) }
            CompositionLocalProvider(LocalIndication provides indication, content = content)
        }
    }
}
