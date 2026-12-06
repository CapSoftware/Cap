package so.cap.mobile.designsystem

import androidx.compose.material3.ColorScheme
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.luminance
import org.junit.Assert.assertTrue
import org.junit.Test

class ColorContrastTest {
    @Test fun errorTextReadsOnTheSurfaceInLight() = assertErrorTextReads(LightColorScheme)

    @Test fun errorTextReadsOnTheSurfaceInDark() = assertErrorTextReads(DarkColorScheme)

    @Test fun accentTextReadsOnTheSurfaceInLight() = assertAccentReadsOnSurface(LightColorScheme)

    @Test fun accentTextReadsOnTheSurfaceInDark() = assertAccentReadsOnSurface(DarkColorScheme)

    @Test fun accentTextReadsOnAccentColoursInLight() = assertAccentTextReads(LightColorScheme)

    @Test fun accentTextReadsOnAccentColoursInDark() = assertAccentTextReads(DarkColorScheme)

    private fun assertErrorTextReads(scheme: ColorScheme) {
        assertContrast(scheme.error, scheme.surface, "error on surface")
    }

    private fun assertAccentReadsOnSurface(scheme: ColorScheme) {
        assertContrast(scheme.primary, scheme.surface, "primary on surface")
        assertContrast(scheme.primary, scheme.background, "primary on background")
    }

    private fun assertAccentTextReads(scheme: ColorScheme) {
        assertContrast(scheme.onPrimary, scheme.primary, "onPrimary on primary")
        assertContrast(scheme.onSecondary, scheme.secondary, "onSecondary on secondary")
        assertContrast(scheme.onTertiary, scheme.tertiary, "onTertiary on tertiary")
    }

    private fun assertContrast(foreground: Color, background: Color, label: String) {
        val text = foreground.luminance()
        val surface = background.luminance()
        val contrast = (maxOf(text, surface) + 0.05f) / (minOf(text, surface) + 0.05f)
        assertTrue("$label has a contrast of $contrast to 1", contrast >= 4.5f)
    }
}
