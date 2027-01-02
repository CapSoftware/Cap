package so.cap.mobile.features.analytics

import android.content.Context
import android.icu.text.DateIntervalFormat
import android.icu.util.DateInterval
import android.icu.util.TimeZone
import android.icu.util.ULocale
import android.text.format.DateFormat
import android.text.format.DateUtils
import java.text.FieldPosition
import java.text.NumberFormat
import java.time.Duration
import java.time.Instant
import java.time.ZoneId
import java.time.ZoneOffset
import java.time.format.DateTimeFormatter
import java.util.Locale
import kotlin.math.abs
import so.cap.kit.AnalyticsMetric
import so.cap.kit.AnalyticsRange
import so.cap.kit.Trend
import so.cap.kit.TrendBaseline
import so.cap.kit.TrendComparison
import so.cap.kit.TrendPoint
import so.cap.mobile.R

// The server counts days from midnight UTC, so days are named in UTC and only hours follow
// the phone. In the phone's zone every day west of London would carry the name of the one before.
internal class TrendFormat(
    private val context: Context,
    val zone: ZoneId = ZoneId.systemDefault(),
    private val locale: Locale = context.resources.configuration.locales[0],
    private val is24Hour: Boolean = DateFormat.is24HourFormat(context),
) {
    private val number = NumberFormat.getIntegerInstance(locale)
    private val percent = NumberFormat.getPercentInstance(locale)
    private val hour = formatter(if (is24Hour) "Hm" else "h", zone)
    private val weekday = formatter("EEE", ZoneOffset.UTC)
    private val day = formatter("MMMd", ZoneOffset.UTC)
    private val month = formatter("MMM", ZoneOffset.UTC)
    private val monthAndYear = formatter("yMMM", ZoneOffset.UTC)
    private val fullDay = formatter("EEEEMMMMd", ZoneOffset.UTC)
    private val longDay = formatter("MMMMd", ZoneOffset.UTC)
    private val dayAndYear = formatter("yMMMMd", ZoneOffset.UTC)

    private fun formatter(skeleton: String, zone: ZoneId) =
        DateTimeFormatter.ofPattern(DateFormat.getBestDateTimePattern(locale, skeleton), locale)
            .withZone(zone)

    private fun text(id: Int, vararg values: Any) = context.getString(id, *values)

    fun number(value: Int): String = number.format(value)

    fun share(value: Int, total: Int): String {
        if (total <= 0) return percent.format(0)
        val share = value.toDouble() / total
        return if (value > 0 && share < 0.01) text(R.string.analytics_under, percent.format(0.01))
        else percent.format(share)
    }

    fun axis(trend: Trend, range: AnalyticsRange, point: TrendPoint): String =
        when (range) {
            AnalyticsRange.DAY -> hour.format(point.at)
            AnalyticsRange.WEEK -> weekday.format(point.at)
            AnalyticsRange.MONTH -> day.format(point.at)
            AnalyticsRange.LIFETIME ->
                if (trend.spansMonths)
                    (if (trend.isWithinAYear) month else monthAndYear).format(point.at)
                else day.format(point.at)
        }

    private fun interval(point: TrendPoint, skeleton: String, zone: ZoneId): String {
        val format = DateIntervalFormat.getInstance(skeleton, ULocale.forLocale(locale))
        format.timeZone = TimeZone.getTimeZone(zone.id)
        // An interval that touches the next day would be written out with both dates.
        fun date(at: Instant) = at.atZone(zone).toLocalDate()
        val end = if (date(point.start) == date(point.end)) point.end else point.end.minusMillis(1)
        val dates = DateInterval(point.start.toEpochMilli(), end.toEpochMilli())
        return format.format(dates, StringBuffer(), FieldPosition(0)).toString()
    }

    fun moment(range: AnalyticsRange, point: TrendPoint): String =
        when {
            range == AnalyticsRange.DAY ->
                text(
                    R.string.analytics_between,
                    interval(point, if (is24Hour) "Hm" else "hm", zone),
                )
            Duration.between(point.start, point.end) > Duration.ofDays(1) ->
                text(R.string.analytics_between, interval(point, "yMMMd", ZoneOffset.UTC))
            else -> text(R.string.analytics_on, fullDay.format(point.at))
        }

    val allTime: String
        get() = text(R.string.analytics_all_time)

    fun period(range: AnalyticsRange, trend: Trend, isWholeDays: Boolean): String =
        when (range) {
            AnalyticsRange.DAY -> text(R.string.analytics_in_day)
            AnalyticsRange.WEEK ->
                text(
                    if (isWholeDays) R.string.analytics_in_full_week else R.string.analytics_in_week
                )
            AnalyticsRange.MONTH ->
                text(
                    if (isWholeDays) R.string.analytics_in_full_month
                    else R.string.analytics_in_month
                )
            AnalyticsRange.LIFETIME ->
                trend.points.firstOrNull()?.let {
                    text(R.string.analytics_since, dayAndYear.format(it.start))
                } ?: allTime
        }

    fun caption(metric: AnalyticsMetric, count: Int, moment: String): String =
        context.resources.getQuantityString(metric.caption, count, moment)

    fun counted(metric: AnalyticsMetric, count: Int): String =
        context.resources.getQuantityString(metric.counted, count, number(count))

    fun viewsInAll(count: Int): String =
        context.resources.getQuantityString(
            R.plurals.analytics_count_views_in_all,
            count,
            number(count),
        )

    fun comparison(comparison: TrendComparison): String =
        when (comparison) {
            is TrendComparison.Percent ->
                text(
                    if (comparison.change > 0) R.string.analytics_up else R.string.analytics_down,
                    percent.format(abs(comparison.change) / 100.0),
                    text(comparison.baseline.title),
                )
            is TrendComparison.Count ->
                text(
                    if (comparison.change > 0) R.string.analytics_more
                    else R.string.analytics_fewer,
                    number(abs(comparison.change)),
                    text(comparison.baseline.title),
                )
            is TrendComparison.Level ->
                text(R.string.analytics_level, text(comparison.baseline.title))
            is TrendComparison.NoneBefore ->
                text(R.string.analytics_none_before, text(comparison.baseline.title))
            is TrendComparison.DailyAverage ->
                text(R.string.analytics_average, average(comparison.value))
        }

    private fun average(value: Double): String =
        NumberFormat.getNumberInstance(locale)
            .apply { maximumFractionDigits = if (value < 10) 1 else 0 }
            .format(value)

    fun busiest(range: AnalyticsRange, trend: Trend): String? {
        val point = trend.busiest?.let(trend.points::get) ?: return null
        val moment =
            when {
                range == AnalyticsRange.DAY -> interval(point, if (is24Hour) "Hm" else "h", zone)
                Duration.between(point.start, point.end) > Duration.ofDays(1) ->
                    interval(point, "MMMd", ZoneOffset.UTC)
                else -> day.format(point.at)
            }
        return text(R.string.analytics_busiest, moment, number(point.value))
    }

    // Days are the server's, so "today" is only right while the phone is on the same date.
    private fun isToday(point: TrendPoint, now: Instant): Boolean {
        val day = point.start.atZone(ZoneOffset.UTC).toLocalDate()
        return day == now.atZone(ZoneOffset.UTC).toLocalDate() &&
            day == now.atZone(zone).toLocalDate()
    }

    fun sinceThen(point: TrendPoint, now: Instant): String =
        if (isToday(point, now)) text(R.string.analytics_more_today, number(point.value))
        else text(R.string.analytics_more_on, number(point.value), weekday.format(point.at))

    fun alsoCounts(point: TrendPoint, now: Instant): String =
        if (isToday(point, now)) text(R.string.analytics_with_today)
        else text(R.string.analytics_with_day, weekday.format(point.at))

    // Says something about the point you hold that the number and its date don't.
    fun detail(range: AnalyticsRange, trend: Trend, total: Int, index: Int): String {
        val point = trend.points[index]
        return when {
            point.isUnfinished -> text(R.string.analytics_so_far)
            point.isCut && range == AnalyticsRange.LIFETIME -> {
                val days = point.days
                val others = trend.points.getOrNull(index + 1)?.days ?: days
                context.resources.getQuantityString(
                    R.plurals.analytics_part_of_days,
                    days,
                    number(days),
                    number(others),
                )
            }
            point.isCut ->
                text(
                    if (range == AnalyticsRange.DAY) R.string.analytics_part_of_hour
                    else R.string.analytics_part_of_day
                )
            index == trend.busiest -> text(R.string.analytics_the_busiest)
            point.value == 0 -> ""
            else -> text(R.string.analytics_of_total, share(point.value, total))
        }
    }

    fun day(point: TrendPoint): String = longDay.format(point.at)

    fun age(fetchedAt: Instant, now: Instant): String =
        if (Duration.between(fetchedAt, now) < Duration.ofMinutes(1)) {
            text(R.string.analytics_just_now)
        } else {
            DateUtils.getRelativeTimeSpanString(
                    fetchedAt.toEpochMilli(),
                    now.toEpochMilli(),
                    DateUtils.MINUTE_IN_MILLIS,
                )
                .toString()
                .replaceFirstChar { it.lowercase(locale) }
        }

    fun dayStart(now: Instant): String? {
        val offset = zone.rules.getOffset(now)
        if (offset.totalSeconds == 0) return null
        val midnight = now.atZone(ZoneOffset.UTC).toLocalDate().atStartOfDay(ZoneOffset.UTC)
        return formatter(if (is24Hour) "Hm" else "hm", zone).format(midnight)
    }
}

private val TrendPoint.days: Int
    get() = Duration.between(start, end).toDays().toInt()

private val Trend.isWithinAYear: Boolean
    get() {
        fun year(at: Instant) = at.atZone(ZoneOffset.UTC).year
        return year(points.first().start) == year(points.last().at)
    }

internal val AnalyticsMetric.title: Int
    get() =
        when (this) {
            AnalyticsMetric.VIEWS -> R.string.analytics_views
            AnalyticsMetric.COMMENTS -> R.string.analytics_comments
            AnalyticsMetric.REACTIONS -> R.string.analytics_reactions
            AnalyticsMetric.CAPS -> R.string.analytics_caps
        }

private val AnalyticsMetric.caption: Int
    get() =
        when (this) {
            AnalyticsMetric.VIEWS -> R.plurals.analytics_caption_views
            AnalyticsMetric.COMMENTS -> R.plurals.analytics_caption_comments
            AnalyticsMetric.REACTIONS -> R.plurals.analytics_caption_reactions
            AnalyticsMetric.CAPS -> R.plurals.analytics_caption_caps
        }

private val AnalyticsMetric.counted: Int
    get() =
        when (this) {
            AnalyticsMetric.VIEWS -> R.plurals.analytics_count_views
            AnalyticsMetric.COMMENTS -> R.plurals.analytics_count_comments
            AnalyticsMetric.REACTIONS -> R.plurals.analytics_count_reactions
            AnalyticsMetric.CAPS -> R.plurals.analytics_count_caps
        }

private val TrendBaseline.title: Int
    get() =
        when (this) {
            TrendBaseline.WEEK_BEFORE -> R.string.analytics_week_before
            TrendBaseline.MONTH_BEFORE -> R.string.analytics_month_before
        }
