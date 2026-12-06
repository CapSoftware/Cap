package so.cap.media

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class AudioTimelineTest {
    private val timeline = AudioTimeline(48_000)

    @Test
    fun aBufferThatFollowsOnNeedsNoSilence() {
        timeline.advance(48_000)
        assertEquals(0L, timeline.silenceBefore(1_000_000))
        assertEquals(0L, timeline.silenceBefore(1_050_000))
        assertEquals(0L, timeline.silenceBefore(950_000))
    }

    @Test
    fun aGapLongerThanTheJitterIsFilledUpToTheBuffer() {
        assertEquals(38_400L, timeline.silenceBefore(800_000))
        timeline.advance(48_000)
        assertEquals(2_401L, timeline.silenceBefore(1_050_021))
        assertEquals(96_000L, timeline.silenceBefore(3_000_000))
    }

    @Test
    fun aBufferThatIsAlreadyCoveredIsLeftOut() {
        timeline.advance(96_000)
        assertNull(timeline.silenceBefore(1_900_000))
        assertNull(timeline.silenceBefore(0))
        assertEquals(0L, timeline.silenceBefore(1_950_000))
    }

    @Test
    fun audioIsKeptWithinAOneAndAHalfSecondsOfTheVideo() {
        assertEquals(0L, timeline.silenceBehindVideo(1_500_000))
        assertEquals(24_048L, timeline.silenceBehindVideo(1_501_000))
        timeline.advance(24_048)
        assertEquals(0L, timeline.silenceBehindVideo(2_000_000))
        assertEquals(48_000L, timeline.silenceBehindVideo(2_501_000))
    }

    @Test
    fun theEndIsToppedUpAndNeverRewound() {
        timeline.advance(1_000)
        assertEquals(47_000L, timeline.silenceUntil(1_000_000))
        timeline.advance(47_000)
        assertEquals(0L, timeline.silenceUntil(1_000_000))
        assertEquals(0L, timeline.silenceUntil(500_000))
        assertEquals(48_000L, timeline.end)
    }
}
