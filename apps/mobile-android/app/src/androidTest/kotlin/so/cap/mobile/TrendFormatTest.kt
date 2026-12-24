package so.cap.mobile

import android.content.Context
import android.content.res.Configuration
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import java.time.Duration
import java.time.Instant
import java.time.ZoneId
import java.time.ZoneOffset
import java.util.Locale
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test
import org.junit.runner.RunWith
import so.cap.kit.AnalyticsBreakdowns
import so.cap.kit.AnalyticsCounts
import so.cap.kit.AnalyticsData
import so.cap.kit.AnalyticsMetric
import so.cap.kit.AnalyticsPoint
import so.cap.kit.AnalyticsRange
import so.cap.kit.AnalyticsSnapshot
import so.cap.kit.Trend
import so.cap.mobile.features.analytics.TrendFormat

@RunWith(AndroidJUnit4::class)
class TrendFormatTest {
    private val now = Instant.parse("2026-12-23T13:20:00Z")

    private fun format(
        locale: Locale = Locale.UK,
        zone: ZoneId = ZoneOffset.UTC,
        is24Hour: Boolean = true,
    ): TrendFormat {
        val context = ApplicationProvider.getApplicationContext<Context>()
        val configuration = Configuration(context.resources.configuration)
        configuration.setLocale(locale)
        return TrendFormat(
            context.createConfigurationContext(configuration),
            zone,
            locale,
            is24Hour,
        )
    }

    private fun trend(range: AnalyticsRange, vararg views: Pair<String, Int>): Trend {
        val points = views.map { (at, count) -> AnalyticsPoint(at, views = count) }
        val data = AnalyticsData(null, AnalyticsCounts(), points, AnalyticsBreakdowns())
        return Trend.of(AnalyticsSnapshot(data, now), range, AnalyticsMetric.VIEWS)
    }

    // ICU separates times with narrow and non-breaking spaces that differ between Android versions.
    private fun String.plain() = replace(Regex("[\\u2009\\u202F\\u00A0]"), " ")

    @Test
    fun anAgeIsWrittenOutSoItsSentenceEndsWithOneFullStop() {
        fun age(minutes: Long) = format().age(now.minus(Duration.ofMinutes(minutes)), now)
        assertEquals("just now", age(0))
        assertEquals("1 minute ago", age(1))
        assertEquals("7 minutes ago", age(7))
        assertEquals("2 hours ago", age(150))
    }

    @Test
    fun aCountOfEverythingSaysSo() {
        assertEquals("1 view in all", format().viewsInAll(1))
        assertEquals("2,310 views in all", format().viewsInAll(2310))
    }

    @Test
    fun aDayKeepsTheNameTheServerGaveItWhereverThePhoneIs() {
        val trend =
            trend(
                AnalyticsRange.WEEK,
                "2026-12-21T00:00:00Z" to 4,
                "2026-12-22T00:00:00Z" to 9,
                "2026-12-23T00:00:00Z" to 2,
            )

        for (zone in listOf("America/Los_Angeles", "UTC", "Pacific/Auckland")) {
            val format = format(zone = ZoneId.of(zone))
            val point = trend.points[0]
            assertEquals("Mon", format.axis(trend, AnalyticsRange.WEEK, point))
            assertEquals(
                "on Monday 21 December",
                format.moment(AnalyticsRange.WEEK, point).replace(",", ""),
            )
            assertEquals("Busiest 22 Dec, with 9", format.busiest(AnalyticsRange.WEEK, trend))
        }
    }

    @Test
    fun anHourIsShownInThePhonesTimeAndClock() {
        val trend =
            trend(AnalyticsRange.DAY, "2026-12-23T11:00:00Z" to 4, "2026-12-23T12:00:00Z" to 1)
        val point = trend.points[0]
        val india = ZoneId.of("Asia/Kolkata")

        val clock = format(zone = india)
        assertEquals(
            "from 16:30–17:30",
            clock.moment(AnalyticsRange.DAY, point).replace(" – ", "–"),
        )
        val lastHour = trend(AnalyticsRange.DAY, "2026-12-22T23:00:00Z" to 4).points[0]
        assertEquals(
            "from 23:00–23:59",
            format().moment(AnalyticsRange.DAY, lastHour).replace(" – ", "–"),
        )
        val american = format(Locale.US, ZoneId.of("America/New_York"), is24Hour = false)
        assertEquals("6 AM", american.axis(trend, AnalyticsRange.DAY, point).plain())
    }

    @Test
    fun numbersAndSharesFollowTheLocale() {
        assertEquals("12,480", format().number(12_480))
        assertEquals("12.480", format(Locale.GERMANY).number(12_480))
        assertEquals("25%", format().share(3, 12))
        assertEquals("under 1%", format().share(1, 4_000))
        assertEquals("0%", format().share(0, 0))
    }

    @Test
    fun theDayBoundaryIsOnlyExplainedWhereItIsNotMidnight() {
        assertNull(format().dayStart(now))
        assertEquals("16:00", format(zone = ZoneId.of("America/Los_Angeles")).dayStart(now))
        assertEquals("05:30", format(zone = ZoneId.of("Asia/Kolkata")).dayStart(now))
    }

    @Test
    fun theDetailSaysWhatTheNumberDoesNot() {
        val trend =
            trend(
                AnalyticsRange.WEEK,
                "2026-12-20T00:00:00Z" to 0,
                "2026-12-21T00:00:00Z" to 5,
                "2026-12-22T00:00:00Z" to 13,
                "2026-12-23T00:00:00Z" to 2,
            )
        val format = format()

        assertEquals(
            listOf("", "25% of the total", "The busiest", "So far"),
            trend.points.indices.map { format.detail(AnalyticsRange.WEEK, trend, 20, it) },
        )
        val part = trend.copy(points = listOf(trend.points[1].copy(isCut = true)))
        assertEquals(
            listOf("Only part of the hour", "Only part of the day"),
            listOf(AnalyticsRange.DAY, AnalyticsRange.MONTH).map { format.detail(it, part, 5, 0) },
        )
    }

    @Test
    fun aShortFirstPointOfAllTimeSaysHowShortItIs() {
        val trend =
            trend(
                AnalyticsRange.LIFETIME,
                "2026-12-14T00:00:00Z" to 6,
                "2026-12-17T00:00:00Z" to 5,
                "2026-12-20T00:00:00Z" to 13,
                "2026-12-23T00:00:00Z" to 2,
            )
        fun detail(days: Long): String {
            val first =
                trend.points[0].let {
                    it.copy(start = it.end.minus(Duration.ofDays(days)), isCut = true)
                }
            val short = trend.copy(points = listOf(first) + trend.points.drop(1))
            return format().detail(AnalyticsRange.LIFETIME, short, 26, 0)
        }

        assertEquals("Only 1 day, the rest are 3", detail(1))
        assertEquals("Only 2 days, the rest are 3", detail(2))
    }

    @Test
    fun theDayStillGoingOnIsOnlyTodayWhileThePhoneIsOnTheSameDate() {
        val today = trend(AnalyticsRange.WEEK, "2026-12-23T00:00:00Z" to 36).points[0]

        assertEquals("36 more today", format().sinceThen(today, now))
        assertEquals("Today included", format().alsoCounts(today, now))
        assertEquals("36 more on Wed", format().sinceThen(today, now + Duration.ofDays(1)))
        val auckland = format(zone = ZoneId.of("Pacific/Auckland"))
        assertEquals("Wed included", auckland.alsoCounts(today, now))
    }
}
