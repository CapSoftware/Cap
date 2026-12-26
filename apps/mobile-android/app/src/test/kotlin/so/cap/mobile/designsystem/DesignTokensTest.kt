package so.cap.mobile.designsystem

import androidx.compose.animation.core.FloatSpringSpec
import androidx.compose.animation.core.SpringSpec
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.luminance
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.em
import androidx.compose.ui.unit.sp
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class DesignTokensTest {
    @Test
    fun coreLightAndDarkColoursMatchTheDesign() {
        assertEquals(Color(0xFFFFFFFF), LightCapColors.canvas)
        assertEquals(Color(0xFF0A0C10), LightCapColors.onCanvas)
        assertEquals(Color(0xFF5B6472), LightCapColors.onCanvasSecondary)
        assertEquals(Color(0xFFF3F6FB), LightCapColors.panel)
        assertEquals(Color(0xFF2356BD), LightCapColors.link)
        assertEquals(Color(0xFF0A0C10), DarkCapColors.canvas)
        assertEquals(Color(0xFFAFBBD0), DarkCapColors.onCanvasSecondary)
        assertEquals(Color(0xFF141922), DarkCapColors.panel)
        assertEquals(Color(0xFFADC9FF), DarkCapColors.link)
        for (colors in listOf(LightCapColors, DarkCapColors)) {
            assertEquals(Color(0xFF326CE2), colors.action)
            assertEquals(Color(0xFF4785FF), colors.blue)
            assertEquals(Color(0xFFFF345C), colors.playhead)
        }
    }

    @Test
    fun artworkColoursMatchTheDesign() {
        assertEquals(Color(0xFF30A46C), CapAnnotationColors.green)
        assertEquals(Color(0xFFFFD60A), CapAnnotationColors.yellow)
        assertEquals(Color(0xFFFF8A00), CapAnnotationColors.orange)
        assertEquals(Color(0xFF2EB4FF), CapAnnotationColors.sky)
        assertEquals(
            listOf(Color(0xFF0090FF), Color(0xFF2EB4FF), Color(0xFFC5EAFF)),
            CapWallpaperColors.sky,
        )
    }

    @Test
    fun everySurfaceKeepsItsTextReadable() {
        val palettes = listOf(LightCapColors, DarkCapColors, DarkCapColors.raised(), MediaCapColors)
        for (colors in palettes) {
            for (surface in listOf(colors.canvas, colors.panel, colors.quietFill, colors.thumb)) {
                assertContrast(colors.onCanvas, surface, 4.5f)
                assertContrast(colors.onCanvasSecondary, surface, 4.5f)
                assertContrast(colors.link, surface, 4.5f)
            }
            for (surface in listOf(colors.canvas, colors.panel)) {
                assertContrast(colors.success, surface, 4.5f)
                assertContrast(colors.warning, surface, 4.5f)
                assertContrast(colors.switchOffTrack, surface, 3f)
                assertContrast(colors.focus, surface, 3f)
            }
        }
    }

    @Test
    fun surfacesGetLighterAsTheyRiseAtNight() {
        val raised = DarkCapColors.raised()
        val steps =
            listOf(DarkCapColors.canvas, DarkCapColors.panel, raised.panel, raised.quietFill)
        assertEquals(DarkCapColors.panel, raised.canvas)
        steps.zipWithNext { lower, higher ->
            assertTrue(higher.luminance() > lower.luminance())
        }
        assertEquals(LightCapColors, LightCapColors.raised())
    }

    @Test
    fun typeScaleMatchesTheDesign() {
        assertType(CapType.idleClock, 116, 122)
        assertType(CapType.libraryTitle, 46, 54)
        assertType(CapType.metric, 40, 44)
        assertType(CapType.opening, 36, 40)
        assertType(CapType.section, 32, 36)
        assertType(CapType.mediaTime, 32, 38)
        assertType(CapType.panelHeading, 26, 32)
        assertType(CapType.heading, 22, 28)
        assertType(CapType.clock, 20, 26)
        assertType(CapType.reading, 17, 25)
        assertType(CapType.rowTitle, 17, 23)
        assertType(CapType.bodyText, 16, 23)
        assertType(CapType.control, 16, 22)
        assertType(CapType.secondary, 14, 20)
        assertType(CapType.caption, 13, 18)
        assertType(CapType.label, 12, 16)
    }

    // Tabular zeros in Instrument Sans are 48 units apart. Any tracking tighter than this makes
    // the zeros of 0:00 touch, which is easiest to see on the minute dial.
    @Test
    fun timeNeverPullsItsDigitsTogether() {
        for (style in listOf(CapType.idleClock, CapType.metric, CapType.mediaTime, CapType.clock)) {
            assertEquals("tnum", style.fontFeatureSettings)
            assertEquals(FontWeight.Medium, style.fontWeight)
            assertTrue(style.letterSpacing.value >= 0f)
        }
    }

    @Test
    fun aRaisedColonLeavesTheTimeReadable() {
        val time = capTime("1:02:30")
        assertEquals("1:02:30", time.text)
        val raised = time.spanStyles.filter { it.item.baselineShift != null }
        assertEquals(listOf(1, 4), raised.map { it.start })
        assertEquals((-0.03).em, raised.first().item.letterSpacing)
    }

    @Test
    fun springsSettleWithinTheirBudget() {
        assertSettles(CapMotion.snappy(), 260)
        assertSettles(CapMotion.smooth(), 380)
        assertSettles(CapMotion.gentle(), 520)
        assertSettles(CapMotion.bouncy(), 480)
        assertSettles(CapMotion.fade(), 220)
    }

    private fun assertSettles(spec: SpringSpec<Float>, withinMillis: Long) {
        val millis =
            FloatSpringSpec(spec.dampingRatio, spec.stiffness, 0.01f).getDurationNanos(0f, 1f, 0f) /
                1_000_000
        assertTrue("settles in $millis ms", millis in 1..withinMillis)
    }

    private fun assertType(style: TextStyle, size: Int, lineHeight: Int) {
        assertEquals(size.sp, style.fontSize)
        assertEquals(lineHeight.sp, style.lineHeight)
    }

    private fun assertContrast(foreground: Color, background: Color, minimum: Float) {
        val first = foreground.luminance()
        val second = background.luminance()
        val ratio = (maxOf(first, second) + 0.05f) / (minOf(first, second) + 0.05f)
        assertTrue("$foreground on $background reads at $ratio:1", ratio >= minimum)
    }
}
