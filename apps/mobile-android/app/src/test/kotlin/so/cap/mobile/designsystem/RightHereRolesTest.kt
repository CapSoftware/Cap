package so.cap.mobile.designsystem

import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.luminance
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class RightHereRolesTest {
    @Test
    fun labelsLinksAndFocusReadOnBothPageBackgrounds() {
        for (colors in listOf(LightCapColors, DarkCapColors)) {
            for (background in listOf(colors.canvas, colors.panel)) {
                assertContrast(colors.onCanvas, background)
                assertContrast(colors.onCanvasSecondary, background)
                assertContrast(colors.link, background)
                assertContrast(colors.focus, background, 3f)
                assertContrast(colors.playhead, background, 3f)
            }
            assertContrast(colors.onAction, colors.action)
            for (background in listOf(colors.viewer, colors.tray, colors.selectedTray)) {
                assertContrast(Color.White, background)
                assertContrast(colors.viewerFocus, background, 3f)
            }
        }
    }

    @Test
    fun materialSurfacesUseTheSamePageRoles() {
        for ((scheme, colors) in
            listOf(LightColorScheme to LightCapColors, DarkColorScheme to DarkCapColors)) {
            assertEquals(colors.canvas, scheme.background)
            assertEquals(colors.canvas, scheme.surface)
            assertEquals(colors.onCanvas, scheme.onSurface)
            assertEquals(colors.onCanvasSecondary, scheme.onSurfaceVariant)
            assertEquals(colors.panel, scheme.surfaceContainer)
            assertEquals(colors.link, scheme.primary)
        }
    }

    @Test
    fun timeUsesScalableTabularDigitsAndLinksAreUnderlined() {
        for (style in listOf(CapType.idleClock, CapType.mediaTime, CapType.timeLink)) {
            assertEquals("tnum", style.fontFeatureSettings)
            assertTrue(style.fontSize.isSp)
            assertTrue(style.lineHeight.isSp)
        }
        assertEquals(TextDecoration.Underline, CapType.timeLink.textDecoration)
        assertEquals(16.sp, CapType.timeLink.fontSize)
        assertTrue(CapTheme.touchTarget >= 48.dp)
    }

    private fun assertContrast(foreground: Color, background: Color, minimum: Float = 4.5f) {
        val first = foreground.luminance()
        val second = background.luminance()
        val ratio = (maxOf(first, second) + 0.05f) / (minOf(first, second) + 0.05f)
        assertTrue("$foreground on $background reads at $ratio:1", ratio >= minimum)
    }
}
