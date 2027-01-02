package so.cap.kit

import java.time.Instant
import java.time.YearMonth
import java.time.ZoneId
import java.util.Locale
import org.junit.Assert.assertEquals
import org.junit.Test

class LibraryTimelineTest {
    private val london = ZoneId.of("Europe/London")
    private val timeline = at("2026-12-23T12:00:00Z")

    private fun at(now: String, is24Hour: Boolean = true) =
        LibraryTimeline(Instant.parse(now), london, Locale.UK, is24Hour)

    private fun LibraryTimeline.period(created: String) = period(Instant.parse(created))

    private fun LibraryTimeline.under(created: String) =
        Instant.parse(created).let { stampUnder(period(it), it) }

    @Test
    fun capsFallIntoTodayYesterdayThisWeekAndMonths() {
        assertEquals(LibraryPeriod.Today, timeline.period("2026-12-23T00:00:00Z"))
        assertEquals(LibraryPeriod.Yesterday, timeline.period("2026-12-22T23:59:59Z"))
        assertEquals(LibraryPeriod.ThisWeek, timeline.period("2026-12-21T00:00:00Z"))
        assertEquals(
            LibraryPeriod.Month(YearMonth.of(2026, 12)),
            timeline.period("2026-12-20T23:59:59Z"),
        )
        assertEquals(
            LibraryPeriod.Month(YearMonth.of(2025, 11)),
            timeline.period("2025-11-30T10:00:00Z"),
        )
    }

    @Test
    fun theDayFollowsTheTimeZoneAndNotUtc() {
        val summer = at("2026-07-01T00:30:00Z")

        assertEquals(LibraryPeriod.Today, summer.period("2026-06-30T23:10:00Z"))
        assertEquals(LibraryPeriod.Yesterday, summer.period("2026-06-30T22:50:00Z"))
    }

    @Test
    fun aClockThatRunsBehindTheServerStillSaysToday() {
        assertEquals(LibraryPeriod.Today, timeline.period("2026-12-24T09:00:00Z"))
        assertEquals("Just now", timeline.under("2026-12-24T09:00:00Z"))
    }

    @Test
    fun onAMondayYesterdayComesBeforeTheWeek() {
        val monday = at("2026-12-21T12:00:00Z")

        assertEquals(LibraryPeriod.Yesterday, monday.period("2026-12-20T12:00:00Z"))
        assertEquals(
            LibraryPeriod.Month(YearMonth.of(2026, 12)),
            monday.period("2026-12-19T12:00:00Z"),
        )
    }

    @Test
    fun monthsOfAnotherYearNameTheYear() {
        assertEquals("November", timeline.monthName(YearMonth.of(2026, 11)))
        assertEquals("November 2025", timeline.monthName(YearMonth.of(2025, 11)))
    }

    @Test
    fun theStampOnlySaysWhatTheHeadingDoesNot() {
        assertEquals("Just now", timeline.under("2026-12-23T11:59:30Z"))
        assertEquals("42 min ago", timeline.under("2026-12-23T11:18:00Z"))
        assertEquals("09:05", timeline.under("2026-12-23T09:05:00Z"))
        assertEquals("18:30", timeline.under("2026-12-22T18:30:00Z"))
        assertEquals("Monday", timeline.under("2026-12-21T18:30:00Z"))
        assertEquals("4 Dec", timeline.under("2026-12-04T18:30:00Z"))
    }

    @Test
    fun theClockFollowsThePhone() {
        val stamp = at("2026-12-23T22:00:00Z", is24Hour = false).under("2026-12-23T15:05:00Z")

        assertEquals("3:05 pm", stamp.lowercase().replace('\u202f', ' '))
    }

    @Test
    fun withoutHeadingsTheStampSaysTheDay() {
        fun stamp(created: String) = timeline.stamp(Instant.parse(created))

        assertEquals("Today", stamp("2026-12-23T09:05:00Z"))
        assertEquals("Yesterday", stamp("2026-12-22T09:05:00Z"))
        assertEquals("Monday", stamp("2026-12-21T09:05:00Z"))
        assertEquals("4 Dec", stamp("2026-12-04T09:05:00Z"))
        assertEquals("4 Dec 2025", stamp("2025-12-04T09:05:00Z"))
    }

    @Test
    fun underOneRecentHeadingTheStampNamesTheDay() {
        fun stamp(created: String) =
            timeline.stampUnder(LibraryPeriod.Recent, Instant.parse(created))

        assertEquals("42 min ago", stamp("2026-12-23T11:18:00Z"))
        assertEquals("Today", stamp("2026-12-23T09:05:00Z"))
        assertEquals("Yesterday", stamp("2026-12-22T09:05:00Z"))
        assertEquals("Monday", stamp("2026-12-21T09:05:00Z"))
    }

    @Test
    fun aShortFinishedGroupNeverEndsBesideAHole() {
        for (count in 1..LibraryTimeline.SMALL_PERIOD) {
            for (leads in listOf(true, false)) {
                val wide = LibraryTimeline.widePictures(count, leads, finished = true)
                assertEquals("$count, leads $leads", 0, (count - wide.size) % 2)
            }
        }
    }

    @Test
    fun theNewestCapLeadsEvenWhileItsGroupIsStillLoading() {
        assertEquals(setOf(0), LibraryTimeline.widePictures(30, leads = true, finished = false))
        assertEquals(setOf(0), LibraryTimeline.widePictures(30, leads = true, finished = true))
        assertEquals(setOf(0, 3), LibraryTimeline.widePictures(4, leads = true, finished = true))
    }

    @Test
    fun aGroupThatIsLongOrStillLoadingKeepsItsColumns() {
        assertEquals(
            emptySet<Int>(),
            LibraryTimeline.widePictures(3, leads = false, finished = false),
        )
        assertEquals(
            emptySet<Int>(),
            LibraryTimeline.widePictures(11, leads = false, finished = true),
        )
        assertEquals(
            emptySet<Int>(),
            LibraryTimeline.widePictures(0, leads = true, finished = true),
        )
    }
}
