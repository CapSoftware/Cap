package so.cap.mobile.designsystem

import androidx.annotation.DrawableRes
import androidx.compose.foundation.LocalIndication
import androidx.compose.foundation.background
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.selection.LocalTextSelectionColors
import androidx.compose.foundation.text.selection.TextSelectionColors
import androidx.compose.material3.LocalContentColor
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Shapes
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.ReadOnlyComposable
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.dropShadow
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
    val hairline = 1.dp
    val thumbnailRadius = 12.dp
    val controlRadius = 12.dp
    val actionRadius = 16.dp
    val cardRadius = 16.dp
    val groupRadius = 20.dp
    val sheetRadius = 28.dp
    val pillRadius = 999.dp

    val colors: CapColors
        @Composable @ReadOnlyComposable get() = LocalCapColors.current

    val isDark: Boolean
        @Composable @ReadOnlyComposable get() = colors.isDark

    @get:DrawableRes
    val lockup: Int
        @Composable
        @ReadOnlyComposable
        get() = if (isDark) R.drawable.cap_lockup_reversed else R.drawable.cap_lockup_positive
}

fun Modifier.capFloatingShadow(shape: Shape): Modifier =
    dropShadow(shape, FloatingAmbient).dropShadow(shape, FloatingContact)

private val FloatingAmbient =
    Shadow(
        radius = 32.dp,
        color = CapColorTokens.Midnight,
        offset = DpOffset(0.dp, 12.dp),
        alpha = 0.16f,
    )

private val FloatingContact =
    Shadow(
        radius = 6.dp,
        color = CapColorTokens.Midnight,
        offset = DpOffset(0.dp, 1.dp),
        alpha = 0.1f,
    )

private val CapShapes =
    Shapes(
        extraSmall = RoundedCornerShape(CapTheme.controlRadius),
        small = RoundedCornerShape(CapTheme.controlRadius),
        medium = RoundedCornerShape(CapTheme.cardRadius),
        large = RoundedCornerShape(CapTheme.groupRadius),
        extraLarge = RoundedCornerShape(CapTheme.sheetRadius),
    )

@Composable
fun Modifier.capCardBackground(): Modifier =
    background(CapTheme.colors.panel, RoundedCornerShape(CapTheme.cardRadius))

@Composable
fun CapTheme(darkTheme: Boolean = isSystemInDarkTheme(), content: @Composable () -> Unit) {
    CapColorTheme(if (darkTheme) DarkCapColors else LightCapColors, content)
}

@Composable
fun CapMediaTheme(content: @Composable () -> Unit) {
    CapColorTheme(MediaCapColors, content)
}

@Composable
internal fun CapRaisedTheme(content: @Composable () -> Unit) {
    val colors = CapTheme.colors
    CapColorTheme(remember(colors) { colors.raised() }, content)
}

@Composable
private fun CapColorTheme(colors: CapColors, content: @Composable () -> Unit) {
    val scheme = remember(colors) { colors.materialScheme() }
    val selection =
        remember(colors) { TextSelectionColors(colors.focus, colors.focus.copy(alpha = 0.3f)) }
    CompositionLocalProvider(LocalCapColors provides colors) {
        MaterialTheme(
            colorScheme = scheme,
            motionScheme = CapMotionScheme,
            typography = CapMaterialTypography,
            shapes = CapShapes,
        ) {
            val indication = remember(colors.focus) { CapPressIndication(colors.focus) }
            CompositionLocalProvider(
                LocalIndication provides indication,
                LocalContentColor provides colors.onCanvas,
                LocalTextSelectionColors provides selection,
                content = content,
            )
        }
    }
}
