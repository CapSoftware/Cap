package so.cap.mobile.features.analytics

import java.util.Locale
import org.junit.Assert.assertEquals
import org.junit.Test
import so.cap.kit.AnalyticsBreakdown

class AudienceTest {
    private fun row(name: String, subtitle: String? = null) =
        AnalyticsBreakdown(name = name, subtitle = subtitle, views = 1, percentage = 50.0)

    private fun name(row: AnalyticsBreakdown, isCountry: Boolean = false) =
        audienceName(row, isCountry, unknown = "Not known", locale = Locale.UK)

    @Test
    fun aCountryIsNamedFromItsCode() {
        assertEquals("United Kingdom", name(row("GB"), isCountry = true))
        assertEquals("XX1", name(row("XX1"), isCountry = true))
    }

    @Test
    fun aCityWithACountryCodeNamesTheCountry() {
        assertEquals("London, United Kingdom", name(row("London", "GB")))
        assertEquals("London", name(row("London", "Greater London")))
    }

    @Test
    fun aRowTheServerCouldNotPlaceSaysSo() {
        assertEquals("Not known", name(row("")))
        assertEquals("Not known", name(row("Unknown"), isCountry = true))
        assertEquals("Chrome", name(row("Chrome")))
    }
}
