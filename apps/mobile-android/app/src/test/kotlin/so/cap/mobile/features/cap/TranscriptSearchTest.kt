package so.cap.mobile.features.cap

import org.junit.Assert.assertEquals
import org.junit.Test
import so.cap.kit.TranscriptCue

class TranscriptSearchTest {
    private val cues =
        listOf(
            TranscriptCue(0, 0.0, 2.0, "The Café opens at nine."),
            TranscriptCue(1, 2.0, 4.0, "Zoom handles are new."),
            TranscriptCue(2, 4.0, 6.0, "Résumé the timeline."),
        )

    @Test
    fun searchIgnoresCaseAndAccents() {
        assertEquals(listOf(0), filterCues(cues, "CAFE").map { it.id })
        assertEquals(listOf(2), filterCues(cues, "resume").map { it.id })
        assertEquals(listOf(1), filterCues(cues, "zoom HAND").map { it.id })
    }

    @Test
    fun anEmptySearchShowsEveryCueAndAMissShowsNone() {
        assertEquals(cues, filterCues(cues, ""))
        assertEquals(emptyList<TranscriptCue>(), filterCues(cues, "pricing"))
    }
}
