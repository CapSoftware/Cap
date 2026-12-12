package so.cap.mobile.features.studio

import org.junit.Assert.assertEquals
import org.junit.Test
import so.cap.kit.CaptionStyle

class CaptionStyleChoiceTest {
    @Test
    fun theDesignChoicesMapToTheRenderedCaptionStyles() {
        assertEquals(CaptionStyle.CLEAN, CaptionStyleChoice.Plain.style())
        assertEquals(CaptionStyle.BOLD, CaptionStyleChoice.Block.style())
        assertEquals(CaptionStyle.HIGHLIGHT, CaptionStyleChoice.WordByWord.style())
    }

    @Test
    fun legacyStylesStillHaveAVisibleChoice() {
        assertEquals(CaptionStyleChoice.Plain, CaptionStyle.CLEAN.choice())
        assertEquals(CaptionStyleChoice.Plain, CaptionStyle.MINIMAL.choice())
        assertEquals(CaptionStyleChoice.Block, CaptionStyle.BOLD.choice())
        assertEquals(CaptionStyleChoice.WordByWord, CaptionStyle.HIGHLIGHT.choice())
    }
}
