package so.cap.kit

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Test

class TalkingWhileMutedTest {
    private fun TalkingWhileMuted.hear(level: Float, muted: Boolean, from: Long, to: Long) =
        (from..to step 50).count { heard(level, muted, it) }

    @Test
    fun talkingIntoAMutedMicrophoneIsSaidOnce() {
        val talking = TalkingWhileMuted()
        assertEquals(1, talking.hear(0.7f, muted = true, from = 1_000, to = 4_000))
        assertEquals(0, talking.hear(0.7f, muted = true, from = 4_050, to = 20_000))
    }

    @Test
    fun aCoughOrAQuietRoomIsNotTalking() {
        val talking = TalkingWhileMuted()
        assertEquals(0, talking.hear(0.9f, muted = true, from = 1_000, to = 1_300))
        assertEquals(0, talking.hear(0.1f, muted = true, from = 1_350, to = 9_000))
    }

    @Test
    fun talkingWithTheMicrophoneOnSaysNothing() {
        val talking = TalkingWhileMuted()
        assertEquals(0, talking.hear(0.9f, muted = false, from = 0, to = 9_000))
        assertFalse(talking.heard(0.9f, muted = true, nowMillis = 9_050))
    }
}
