package so.cap.mobile.features.cap

import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.font.FontWeight
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test
import so.cap.kit.Chapter

class SummaryTest {
    private val chapters =
        listOf(Chapter("Intro", 0.0), Chapter("Snapping", 38.0), Chapter("Zoom", 96.0))

    @Test
    fun theActiveChapterIsTheLastOneStartedOnceSomethingHasPlayed() {
        assertNull(activeChapter(chapters, 0.0))
        assertEquals(0, activeChapter(chapters, 0.1))
        assertEquals(0, activeChapter(chapters, 37.9))
        assertEquals(1, activeChapter(chapters, 38.0))
        assertEquals(2, activeChapter(chapters, 500.0))
        assertNull(activeChapter(emptyList(), 10.0))
        assertNull(activeChapter(listOf(Chapter("Late", 20.0)), 10.0))
    }

    @Test
    fun summariesRenderBoldAndItalicMarkdown() {
        val text = summaryText("**Overview.** Richie shows *new* zoom handles.")
        assertEquals("Overview. Richie shows new zoom handles.", text.text)
        val bold = text.spanStyles.single { it.item.fontWeight == FontWeight.SemiBold }
        assertEquals("Overview.", text.text.substring(bold.start, bold.end))
        val italic = text.spanStyles.single { it.item.fontStyle == FontStyle.Italic }
        assertEquals("new", text.text.substring(italic.start, italic.end))
        assertEquals("2 * 3 = 6", summaryText("2 * 3 = 6").text)
    }
}
