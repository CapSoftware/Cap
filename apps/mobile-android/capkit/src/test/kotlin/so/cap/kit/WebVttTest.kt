package so.cap.kit

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class WebVttTest {
    @Test
    fun parsesCuesAndStripsMarkup() {
        val source =
            "WEBVTT\r\n\r\n1\r\n00:00:01.000 --> 00:00:04.500 align:start\r\n" +
                "<v Richie>Hello there</v>\r\n\r\n00:01:02,250 --> 00:01:05.000\n" +
                "Second line\ncontinues\n\nbroken --> cue\nIgnored\n"
        val cues = WebVtt.parse(source)
        assertEquals(2, cues.size)
        assertEquals(1.0, cues[0].start, 0.0)
        assertEquals(4.5, cues[0].end, 0.0)
        assertEquals("Hello there", cues[0].text)
        assertEquals(62.25, cues[1].start, 0.0)
        assertEquals("Second line continues", cues[1].text)
    }

    @Test
    fun activeCueUsesHalfOpenRanges() {
        val cues =
            listOf(
                TranscriptCue(0, 0.0, 2.0, "a"),
                TranscriptCue(1, 2.0, 4.0, "b"),
                TranscriptCue(2, 6.0, 8.0, "c"),
            )
        assertEquals(0, TranscriptCue.active(cues, 0.0)?.id)
        assertEquals(1, TranscriptCue.active(cues, 2.0)?.id)
        assertNull(TranscriptCue.active(cues, 5.0))
        assertNull(TranscriptCue.active(cues, 9.0))
        assertNull(TranscriptCue.active(emptyList(), 1.0))
    }
}

class CaptionPhraseTest {
    private val long =
        TranscriptCue(
            0,
            10.0,
            20.0,
            "So the first thing you will notice is that the timeline now snaps clips to each " +
                "other and to the playhead, which makes trimming much faster",
        )

    @Test
    fun shortCuesShowWhole() {
        val cue = TranscriptCue(0, 0.0, 2.0, "Short and sweet.")
        assertEquals("Short and sweet.", cue.caption(1.0))
    }

    @Test
    fun longCuesSplitIntoEvenPhrasesOfWholeWords() {
        val phrases = TranscriptCue.phrases(long.text, 64)
        assertEquals(3, phrases.size)
        assertTrue(phrases.all { it.length <= 64 })
        assertEquals(long.text, phrases.joinToString(" "))
        val lengths = phrases.map { it.length }
        assertTrue(lengths.max() - lengths.min() < 25)
    }

    @Test
    fun phrasesFollowTheSpeech() {
        val phrases = TranscriptCue.phrases(long.text, 64)
        assertEquals(phrases[0], long.caption(10.2))
        assertEquals(phrases[1], long.caption(15.0))
        assertEquals(phrases[2], long.caption(19.9))
        assertEquals(phrases[2], long.caption(25.0))
    }

    @Test
    fun aSingleLongWordStillShows() {
        val word = "w".repeat(90)
        assertEquals(listOf(word), TranscriptCue.phrases(word, 64))
    }

    @Test
    fun noBreakSpacesSeparateWordsToo() {
        assertEquals(listOf("one", "two"), TranscriptCue.phrases("one\u00A0two", 3))
    }
}
