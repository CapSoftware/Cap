package so.cap.kit

import kotlin.math.PI
import kotlin.math.sin
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class MicrophoneLevelTest {
    private fun tone(amplitude: Double) =
        ByteArray(960 * 2).also { pcm ->
            for (index in 0 until 960) {
                val sample = (sin(2 * PI * 220 * index / 48_000) * amplitude * 32_767).toInt()
                pcm[index * 2] = sample.toByte()
                pcm[index * 2 + 1] = (sample shr 8).toByte()
            }
        }

    @Test
    fun silenceIsNothingAndLouderIsHigher() {
        assertEquals(0f, MicrophoneLevel.of(ByteArray(0)), 0f)
        assertEquals(0f, MicrophoneLevel.of(ByteArray(640)), 0f)
        assertEquals(0f, MicrophoneLevel.of(tone(0.001)), 0f)
        val levels = listOf(0.01, 0.05, 0.2).map { MicrophoneLevel.of(tone(it)) }
        assertEquals(levels.sorted(), levels)
        assertTrue(levels.first() > 0f)
        assertEquals(1f, MicrophoneLevel.of(tone(1.0)), 0f)
    }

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
