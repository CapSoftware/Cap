package so.cap.mobile.services

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Test
import so.cap.kit.ScreenInsets
import so.cap.kit.StatusBars
import so.cap.kit.StudioTrack

class ScreenInsetsProbeTest {
    @Test
    fun aStatusBarMeasuredInOneOrientationIsNotReusedForTheOther() {
        assertEquals(
            84,
            ScreenInsetsProbe.fallbackHeight(84, measuredTurned = false, turned = false),
        )
        assertEquals(63, ScreenInsetsProbe.fallbackHeight(63, measuredTurned = true, turned = true))
        val landscape = ScreenInsetsProbe.fallbackHeight(84, measuredTurned = false, turned = true)
        val portrait = ScreenInsetsProbe.fallbackHeight(63, measuredTurned = true, turned = false)
        assertEquals(0, landscape)
        assertEquals(0, portrait)
        val track = StudioTrack(2400, 1080)
        assertNull(StatusBars.geometry(ScreenInsets(2400, 1080, landscape, emptyList()), track))
        assertNotNull(StatusBars.geometry(ScreenInsets(2400, 1080, 63, emptyList()), track))
    }
}
