package so.cap.kit

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class ExportSizeTest {
    private val minute = EditTimeline(60.0)

    private fun bytes(
        timeline: EditTimeline = minute,
        recorded: Long = 6_000_000,
        output: Int = 8_000_000,
        sound: Boolean = false,
    ) = ExportSize.bytes(timeline, recorded, 8_000_000, output, sound)

    @Test
    fun aQuietRecordingStaysSmall() {
        assertEquals(6_000_000L, bytes())
        assertEquals(3_000_000L, bytes(output = 4_000_000))
    }

    @Test
    fun aBusyRecordingStopsAtTheBitrate() {
        assertEquals(60_000_000L, bytes(recorded = 90_000_000))
    }

    @Test
    fun onlyWhatIsKeptCounts() {
        val half = EditTimeline(60.0, listOf(EditRange(0.0, 30.0)))
        assertEquals(3_000_000L, bytes(half))
    }

    @Test
    fun aFasterClipPacksTheSamePicturesIntoLessTime() {
        val fast = EditTimeline(60.0, listOf(EditRange(0.0, 60.0, 2.0)))
        assertEquals(6_000_000L, bytes(fast))
        assertEquals(30_000_000L, bytes(fast, recorded = 90_000_000))
    }

    @Test
    fun soundIsAddedForAsLongAsItPlays() {
        assertEquals(6_000_000L + 960_000, bytes(sound = true))
    }

    @Test
    fun anUnreadableRecordingGivesNoSize() {
        assertNull(bytes(recorded = 0))
    }
}
