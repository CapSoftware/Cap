package so.cap.mobile.designsystem

import androidx.compose.material3.ColorScheme
import androidx.compose.ui.graphics.luminance
import org.junit.Assert.assertTrue
import org.junit.Test

class ColorContrastTest {
    @Test fun errorTextReadsOnTheSurfaceInLight() = assertErrorTextReads(LightColorScheme)

    @Test fun errorTextReadsOnTheSurfaceInDark() = assertErrorTextReads(DarkColorScheme)

    private fun assertErrorTextReads(scheme: ColorScheme) {
        val text = scheme.error.luminance()
        val surface = scheme.surface.luminance()
        val contrast = (maxOf(text, surface) + 0.05f) / (minOf(text, surface) + 0.05f)
        assertTrue("error on surface has a contrast of $contrast to 1", contrast >= 4.5f)
    }
}
