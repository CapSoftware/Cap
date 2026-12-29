package so.cap.mobile.features.studio

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class StudioAudioEndTest {
    @Test
    fun onlyTheMeasuredActiveSoftwareModuleQualifies() {
        val name = "com.google.android.media.swcodec"
        assertTrue(matchesLegacyModule(name, 350820300, true))
        assertFalse(matchesLegacyModule(null, 350820300, true))
        assertFalse(matchesLegacyModule(name, 350820300, false))
        assertFalse(matchesLegacyModule(name, 350820301, true))
        assertFalse(matchesLegacyModule(name, 351504020, true))
        assertFalse(matchesLegacyModule("com.android.media.swcodec", 350820300, true))
    }

    @Test
    fun emptyOrAlreadyTrimmedOutputNeverGetsAnotherDrain() {
        assertNull(legacyAacTail(0, 1600, 0))
        assertNull(legacyAacTail(106368, 0, 0))
        assertNull(legacyAacTail(106368, 2048, 0))
        assertNull(legacyAacTail(106368, 1600, 128))
    }

    @Test
    fun theTailCompletesOnlyPacketsNeededByTheEdit() {
        assertEquals(LegacyAacTail(2048, 0), legacyAacTail(122880, 1600, 0))
        assertEquals(LegacyAacTail(2048, 624), legacyAacTail(122256, 1600, 0))
        assertEquals(LegacyAacTail(2048, 128), legacyAacTail(106368, 1600, 0))
        for (size in 1L..1024L) {
            val tail = checkNotNull(legacyAacTail(size, 1600, 0))
            assertEquals(0L, (size + tail.priming + tail.padding) % 1024)
            assertTrue(tail.padding in 0..1023)
        }
    }
}
