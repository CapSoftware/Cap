package so.cap.mobile.features.cap

import java.time.Instant
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import so.cap.kit.CapComment
import so.cap.kit.Chapter
import so.cap.kit.CommentAuthor
import so.cap.kit.CommentKind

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

    private fun comment(id: String, time: Double?, type: CommentKind) =
        CapComment(
            id,
            "cap_a",
            type,
            "👏",
            time,
            null,
            Instant.EPOCH,
            Instant.EPOCH,
            CommentAuthor("someone", "Sam", null),
        )

    @Test
    fun reactionsRiseHighestWhereMostPeopleReacted() {
        val levels =
            reactionLevels(
                listOf(
                    comment("a", 5.0, CommentKind.EMOJI),
                    comment("b", 55.0, CommentKind.EMOJI),
                    comment("c", 56.0, CommentKind.EMOJI),
                    comment("d", 100.0, CommentKind.EMOJI),
                    comment("words", 20.0, CommentKind.TEXT),
                    comment("untimed", null, CommentKind.EMOJI),
                ),
                duration = 100.0,
                buckets = 10,
            )

        assertEquals(1f, levels[5], 0.001f)
        assertEquals(levels[0], levels[9], 0.001f)
        assertTrue(levels[0] > 0.35f && levels[0] < 1f)
        assertEquals(0f, levels[2], 0f)
    }
}
