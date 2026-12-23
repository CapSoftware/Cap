package so.cap.kit

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class VoiceTrailTest {
    @Test
    fun aQuietRoomLeavesItStill() {
        val trail = VoiceTrail(4)
        assertTrue(trail.isStill)
        trail.push(SoundLevel.scale(0.003))
        assertTrue(trail.isStill)
        assertEquals(0f, trail[0], 0f)
    }

    @Test
    fun aLouderVoiceReachesFurtherAndNeverPassesOne() {
        val trail = VoiceTrail(4)
        trail.push(SoundLevel.scale(0.02))
        trail.push(SoundLevel.scale(0.2))
        trail.push(SoundLevel.scale(1.0))
        assertEquals(1f, trail[0], 0.0001f)
        assertTrue(trail[1] > trail[2])
        assertTrue(trail[2] > 0f)
    }

    @Test
    fun theLevelsMoveOutFromTheNewestAndFallStill() {
        val trail = VoiceTrail(4)
        trail.push(0.6f)
        trail.push(1f)
        assertEquals(1f, trail[0], 0.0001f)
        assertEquals(0.5f, trail[1], 0.0001f)
        assertEquals(0.75f, trail.at(0.5f), 0.0001f)
        assertEquals(0f, trail[3], 0f)
        assertEquals(0f, trail[4], 0f)
        assertFalse(trail.isStill)
        repeat(4) { trail.push(0f) }
        assertTrue(trail.isStill)
    }

    @Test
    fun clearingItLeavesNothingBehind() {
        val trail = VoiceTrail(4)
        trail.push(1f)
        trail.clear()
        assertTrue(trail.isStill)
        assertEquals(0f, trail[0], 0f)
    }
}
