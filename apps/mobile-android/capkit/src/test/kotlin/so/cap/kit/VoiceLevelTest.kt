package so.cap.kit

import kotlin.math.PI
import kotlin.math.sin
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class VoiceLevelTest {
    private fun tone(amplitude: Double, samples: Int = 960): ByteArray {
        val pcm = ByteArray(samples * 2)
        for (index in 0 until samples) {
            val value = (sin(2 * PI * 200 * index / 48_000) * amplitude * 32_767).toInt()
            pcm[index * 2] = value.toByte()
            pcm[index * 2 + 1] = (value shr 8).toByte()
        }
        return pcm
    }

    @Test
    fun silenceAndAQuietRoomAreStill() {
        assertEquals(0f, VoiceLevel.of(ByteArray(1_920)), 0f)
        assertEquals(0f, VoiceLevel.of(ByteArray(0)), 0f)
        assertEquals(0f, VoiceLevel.of(tone(0.003)), 0f)
    }

    @Test
    fun aLouderVoiceReadsHigherAndNeverPassesOne() {
        val soft = VoiceLevel.of(tone(0.02))
        val loud = VoiceLevel.of(tone(0.2))
        assertTrue(soft > 0f)
        assertTrue(loud > soft)
        assertEquals(1f, VoiceLevel.of(tone(1.0)), 0f)
    }

    @Test
    fun theTrailMovesOutFromTheNewestLevelAndFallsStill() {
        val trail = VoiceTrail(4)
        assertTrue(trail.isStill)
        trail.push(0.8f)
        assertEquals(0.8f, trail[0], 0f)
        trail.push(1f)
        assertEquals(1f, trail[0], 0f)
        assertEquals(0.8f, trail[1], 0f)
        assertEquals(0f, trail[3], 0f)
        assertEquals(0f, trail[4], 0f)
        assertFalse(trail.isStill)
        repeat(40) { trail.push(0f) }
        assertTrue(trail.isStill)
        trail.push(0.5f)
        trail.clear()
        assertTrue(trail.isStill)
        assertEquals(0f, trail[0], 0f)
    }
}
