package so.cap.mobile.features.cap

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test
import so.cap.kit.Chapter

class TimelineTest {
    private val chapters =
        listOf(
            Chapter("Intro", 0.0),
            Chapter("Snapping", 30.0),
            Chapter("Zoom", 90.0),
            Chapter("Late", 200.0),
        )

    @Test
    fun gapsSitAtEachChapterAfterTheFirstThatStartsInsideTheVideo() {
        assertEquals(listOf(0.25, 0.75), chapterGaps(chapters, duration = 120.0))
    }

    @Test
    fun aChapterAtTheStartOrBeforeAnyDurationDrawsNoGap() {
        assertEquals(
            emptyList<Double>(),
            chapterGaps(listOf(Chapter("A", 0.0), Chapter("B", 0.0)), 60.0),
        )
        assertEquals(emptyList<Double>(), chapterGaps(chapters, duration = 0.0))
    }

    @Test
    fun theScrubBubbleNamesTheChapterUnderTheFinger() {
        assertEquals("Intro", chapterAt(chapters, 29.9))
        assertEquals("Snapping", chapterAt(chapters, 30.0))
        assertEquals("Late", chapterAt(chapters, 500.0))
        assertNull(chapterAt(listOf(Chapter("Later", 10.0)), 5.0))
    }
}
