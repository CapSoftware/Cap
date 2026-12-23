package so.cap.kit

import java.time.DayOfWeek
import java.time.Duration
import java.time.Instant
import java.time.LocalDate
import java.time.YearMonth
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.time.format.TextStyle
import java.time.temporal.TemporalAdjusters
import java.time.temporal.WeekFields
import java.util.Locale

sealed interface LibraryPeriod {
    data object Today : LibraryPeriod

    data object Yesterday : LibraryPeriod

    data object ThisWeek : LibraryPeriod

    /** Today, yesterday and this week as one, where each on its own would be too short. */
    data object Recent : LibraryPeriod

    data class Month(val month: YearMonth) : LibraryPeriod
}

class LibraryTimeline(
    private val now: Instant = Instant.now(),
    private val zone: ZoneId = ZoneId.systemDefault(),
    private val locale: Locale = Locale.getDefault(),
    private val is24Hour: Boolean = true,
    firstDayOfWeek: DayOfWeek = WeekFields.of(locale).firstDayOfWeek,
) {
    private val today: LocalDate = now.atZone(zone).toLocalDate()
    private val weekStart = today.with(TemporalAdjusters.previousOrSame(firstDayOfWeek))
    private val time = DateTimeFormatter.ofPattern(if (is24Hour) "HH:mm" else "h:mm a", locale)
    private val day = DateTimeFormatter.ofPattern("d MMM", locale)
    private val dayAndYear = DateTimeFormatter.ofPattern("d MMM yyyy", locale)

    fun period(created: Instant): LibraryPeriod {
        val date = created.atZone(zone).toLocalDate()
        return when {
            date >= today -> LibraryPeriod.Today
            date == today.minusDays(1) -> LibraryPeriod.Yesterday
            date >= weekStart -> LibraryPeriod.ThisWeek
            else -> LibraryPeriod.Month(YearMonth.from(date))
        }
    }

    fun monthName(month: YearMonth): String {
        val name = month.month.getDisplayName(TextStyle.FULL_STANDALONE, locale)
        return if (month.year == today.year) name else "$name ${month.year}"
    }

    fun stampUnder(period: LibraryPeriod, created: Instant): String {
        val moment = created.atZone(zone)
        return when (period) {
            LibraryPeriod.Today -> recent(created) ?: time.format(moment)
            LibraryPeriod.Yesterday -> time.format(moment)
            LibraryPeriod.ThisWeek ->
                moment.dayOfWeek.getDisplayName(TextStyle.FULL_STANDALONE, locale)
            LibraryPeriod.Recent -> stamp(created)
            is LibraryPeriod.Month -> day.format(moment)
        }
    }

    fun stamp(created: Instant): String {
        val moment = created.atZone(zone)
        return when (period(created)) {
            LibraryPeriod.Today -> recent(created) ?: "Today"
            LibraryPeriod.Yesterday -> "Yesterday"
            LibraryPeriod.ThisWeek,
            LibraryPeriod.Recent ->
                moment.dayOfWeek.getDisplayName(TextStyle.FULL_STANDALONE, locale)
            is LibraryPeriod.Month ->
                (if (moment.year == today.year) day else dayAndYear).format(moment)
        }
    }

    private fun recent(created: Instant): String? {
        val minutes = Duration.between(created, now).toMinutes()
        return when {
            minutes < 1 -> "Just now"
            minutes < 60 -> "$minutes min ago"
            else -> null
        }
    }

    companion object {
        const val SMALL_PERIOD = 9

        // In a two-column grid an odd group would end beside a hole, so one picture takes the whole
        // row. Only short, finished groups do this: a group that is still loading can change
        // between
        // odd and even, and everything below it would move under the reader's thumb.
        fun widePictures(count: Int, leads: Boolean, finished: Boolean): Set<Int> {
            if (count == 0) return emptySet()
            val fillsHoles = finished && count <= SMALL_PERIOD
            return buildSet {
                if (leads) {
                    add(0)
                    if (fillsHoles && count > 1 && count % 2 == 0) add(count - 1)
                } else if (fillsHoles && count % 2 == 1) {
                    add(0)
                }
            }
        }
    }
}
