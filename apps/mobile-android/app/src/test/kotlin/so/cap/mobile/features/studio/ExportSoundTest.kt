package so.cap.mobile.features.studio

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class ExportSoundTest {
    @Test
    fun aDecoderStartsAgainWhereTheEditGoesBack() {
        val runs = forwardRuns(listOf(5, 6, 6, 9, 0, 1, 7, 7, 3)).map { it.toList() }

        assertEquals(listOf(listOf(5, 6, 9), listOf(0, 1, 7), listOf(3)), runs)
    }

    @Test
    fun onlyTheMeasuredSoftwareModuleIsCorrected() {
        val name = "com.google.android.media.swcodec"

        assertTrue(misreportsDelay(name, 350820300, true))
        assertFalse(misreportsDelay(null, 350820300, true))
        assertFalse(misreportsDelay(name, 350820300, false))
        assertFalse(misreportsDelay(name, 350820301, true))
        assertFalse(misreportsDelay(name, 351504020, true))
        assertFalse(misreportsDelay("com.android.media.swcodec", 350820300, true))
    }
}
