package so.cap.mobile.features.cap

import java.util.Locale
import org.junit.Assert.assertEquals
import org.junit.Test
import so.cap.kit.CapViewer

class SpeedNameTest {
    @Test
    fun speedsReadWithUpToTwoDecimalPlaces() {
        assertEquals(
            listOf("0.5×", "0.75×", "1×", "1.2×", "1.5×", "1.75×", "2×"),
            CapViewer.PLAYBACK_SPEEDS.map { speedName(it, Locale.US) },
        )
    }

    @Test
    fun speedsUseTheLocaleDecimalSeparator() {
        assertEquals("1,75×", speedName(1.75f, Locale.GERMANY))
    }
}
