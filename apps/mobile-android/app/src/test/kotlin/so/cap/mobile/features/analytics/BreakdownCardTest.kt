package so.cap.mobile.features.analytics

import java.util.Locale
import org.junit.Assert.assertEquals
import org.junit.Test
import so.cap.kit.AnalyticsBreakdown

class BreakdownCardTest {
    private fun row(name: String, subtitle: String? = null) =
        AnalyticsBreakdown(name = name, subtitle = subtitle, views = 1, percentage = 50.0)

    private fun label(row: AnalyticsBreakdown, isCountry: Boolean = false) =
        breakdownLabel(row, isCountry, unknown = "Unknown", locale = Locale.UK)

    @Test
    fun aCountryIsNamedFromItsCode() {
        assertEquals("United Kingdom", label(row("GB"), isCountry = true))
        assertEquals("XX1", label(row("XX1"), isCountry = true))
    }

    @Test
    fun aCityWithACountryCodeNamesTheCountry() {
        assertEquals("London, United Kingdom", label(row("London", "GB")))
        assertEquals("London", label(row("London", "Greater London")))
    }

    @Test
    fun aRowWithoutANameIsUnknown() {
        assertEquals("Unknown", label(row("")))
        assertEquals("Chrome", label(row("Chrome")))
    }
}
