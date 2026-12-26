package so.cap.mobile.designsystem

import androidx.compose.animation.core.TweenSpec
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.unit.sp
import org.junit.Assert.assertEquals
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Test

class DesignTokensTest {
    @Test
    fun coreLightAndDarkColoursMatchTheDesign() {
        assertEquals(Color(0xFFFCFCFC), LightCapColors.background)
        assertEquals(Color(0xFF111111), DarkCapColors.background)
        assertEquals(Color(0xFF202020), LightCapColors.text)
        assertEquals(Color(0xFFEEEEEE), DarkCapColors.text)
        assertEquals(Color(0xFF646464), LightCapColors.textSecondary)
        assertEquals(Color(0xFFB4B4B4), DarkCapColors.textSecondary)
        assertEquals(Color(0xFFE0E0E0), LightCapColors.hairline)
        assertEquals(Color(0xFF2A2A2A), DarkCapColors.hairline)
        assertEquals(Color(0xFFE8E8E8), LightCapColors.quietFill)
        assertEquals(Color(0xFF2A2A2A), DarkCapColors.quietFill)
        assertEquals(Color(0xFF4785FF), LightCapColors.blue)
        assertEquals(Color(0xFF4785FF), DarkCapColors.blue)
    }

    @Test
    fun editorAndAccentColoursMatchTheDesign() {
        assertEquals(Color(0xFF111111), LightCapColors.editorBackground)
        assertEquals(Color(0xFFEEEEEE), LightCapColors.editorText)
        assertEquals(Color(0xFFADC9FF), LightCapColors.blueSoft)
        assertEquals(Color(0xFFF74A3A), LightCapColors.record)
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
    fun typeScaleMatchesTheDesign() {
        assertType(CapType.hugeNumeric, 152, 152)
        assertType(CapType.libraryCount, 96, 96)
        assertType(CapType.bigOption, 48, 56)
        assertType(CapType.pickerNumber, 44, 48)
        assertType(CapType.largeMetric, 40, 44)
        assertType(CapType.notificationNumeric, 32, 36)
        assertType(CapType.screenTitle, 28, 34)
        assertType(CapType.detailTitle, 22, 28)
        assertType(CapType.panelTitle, 17, 24)
        assertType(CapType.rowTitle, 16, 22)
        assertType(CapType.body, 15, 22)
        assertType(CapType.metadata, 14, 20)
        assertType(CapType.small, 13, 18)
        assertType(CapType.tinyLabel, 12, 16)
        assertSame(CapFontFamily, CapType.body.fontFamily)
        assertEquals("tnum", CapType.hugeNumeric.fontFeatureSettings)
    }

    @Test
    fun legacyTypeNamesMapOntoTheDesignScale() {
        assertSame(CapType.screenTitle, CapType.largeTitle)
        assertSame(CapType.screenTitle, CapType.title)
        assertSame(CapType.detailTitle, CapType.title2)
        assertSame(CapType.panelTitle, CapType.title3)
        assertSame(CapType.rowTitle, CapType.headline)
        assertSame(CapType.body, CapType.subheadline)
        assertSame(CapType.small, CapType.footnote)
        assertSame(CapType.tinyLabel, CapType.caption)
    }

    @Test
    fun motionUsesTheDesignDurationsAndEasings() {
        assertTween(CapMotion.tick<Int>(), 160)
        assertTween(CapMotion.colour<Int>(), 200)
        assertTween(CapMotion.medium<Int>(), 300)
        assertTween(CapMotion.panel<Int>(), 500)
        assertTween(CapMotion.morph<Int>(), 500)
        val emphasized = CapEasing.emphasized.transform(0.5f)
        val springLike = CapEasing.springLike.transform(0.5f)
        assertTrue(emphasized > 0.5f)
        assertTrue(springLike > 1f)
    }

    private fun assertType(style: androidx.compose.ui.text.TextStyle, size: Int, lineHeight: Int) {
        assertEquals(size.sp, style.fontSize)
        assertEquals(lineHeight.sp, style.lineHeight)
    }

    private fun assertTween(
        spec: androidx.compose.animation.core.FiniteAnimationSpec<*>,
        millis: Int,
    ) {
        assertEquals(millis, (spec as TweenSpec).durationMillis)
    }
}
