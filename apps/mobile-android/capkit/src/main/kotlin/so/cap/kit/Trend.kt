package so.cap.kit

import java.time.Duration
import java.time.Instant
import java.time.ZoneId
import java.time.ZoneOffset
import java.time.temporal.ChronoUnit
import kotlin.math.abs
import kotlin.math.hypot
import kotlin.math.roundToInt
import kotlinx.serialization.Serializable

@Serializable
data class AnalyticsSnapshot(
    val data: AnalyticsData,
    @Serializable(with = InstantSerializer::class) val fetchedAt: Instant,
)

enum class AnalyticsMetric {
    VIEWS,
    COMMENTS,
    REACTIONS,
    CAPS;

    fun value(point: AnalyticsPoint): Int =
        when (this) {
            VIEWS -> point.views
            COMMENTS -> point.comments
            REACTIONS -> point.reactions
            CAPS -> point.caps
        }

    fun total(counts: AnalyticsCounts): Int =
        when (this) {
            VIEWS -> counts.views
            COMMENTS -> counts.comments
            REACTIONS -> counts.reactions
            CAPS -> counts.caps
        }
}

data class TrendPoint(
    val at: Instant,
    val start: Instant,
    val end: Instant,
    val value: Int,
    val isUnfinished: Boolean = false,
    val isCut: Boolean = false,
) {
    val isWhole: Boolean
        get() = !isUnfinished && !isCut
}

data class Trend(val points: List<TrendPoint>, val breaks: Set<Int> = emptySet()) {
    val largest: Int = points.maxOfOrNull { it.value } ?: 0

    // Only whole days are ranked, and none is the busiest once a part of a day has matched it.
    val busiest: Int? =
        points.indices
            .maxByOrNull { points[it].value }
            ?.takeIf { index ->
                largest > 0 && points[index].isWhole && points.count { it.value == largest } == 1
            }

    val spansMonths: Boolean
        get() =
            points.isNotEmpty() &&
                Duration.between(points.first().start, points.last().end) > MONTHS_FROM

    val lastActive: TrendPoint?
        get() = points.lastOrNull { it.value > 0 }

    // The longer range holds the whole of a day that this one only has the end of.
    fun completedBy(wider: Trend?): Trend {
        if (wider == null || points.none { it.isCut }) return this
        val whole = wider.points.filter { it.isWhole }.associateBy { it.start to it.end }
        return copy(points = points.map { if (it.isCut) whole[it.start to it.end] ?: it else it })
    }

    // Cap keeps page views for 90 days (scripts/analytics/tinybird/datasources), yet all time
    // starts at the first Cap and says 0 for the days whose views are gone. Those days aren't
    // shown as quiet: the line starts where there are views to count.
    fun fromFirstKept(now: Instant): Trend {
        val kept = now.truncatedTo(ChronoUnit.DAYS) - VIEWS_KEPT_BEFORE_TODAY
        val first =
            points.indexOfFirst { it.value > 0 }.takeIf { it >= 0 }
                ?: points.indexOfFirst { it.end > kept }.coerceAtLeast(0)
        val rest =
            points.drop(first).mapIndexed { index, point ->
                if (index == 0 && point.start < kept && kept < point.end) {
                    point.copy(start = kept, isCut = true)
                } else point
            }
        return Trend(rest, breaks.map { it - first }.filter { it > 0 }.toSet())
    }

    companion object {
        private val MONTHS_FROM = Duration.ofDays(75)
        private val VIEWS_KEPT_BEFORE_TODAY = Duration.ofDays(89)

        fun of(snapshot: AnalyticsSnapshot, range: AnalyticsRange, metric: AnalyticsMetric): Trend {
            val unit = if (range.usesHourlyBuckets) Duration.ofHours(1) else Duration.ofDays(1)
            val values =
                snapshot.data.chart
                    .mapNotNull { point -> point.date?.let { it to metric.value(point) } }
                    .distinctBy { it.first }
                    .sortedBy { it.first }
            val gaps = values.zipWithNext { a, b -> Duration.between(a.first, b.first) }
            // The server adds up days so that all time fits in 96 points, and dates each point
            // by the last day in it. The final point can hold fewer days than the others.
            val step =
                if (range == AnalyticsRange.LIFETIME) gaps.dropLast(1).minOrNull() ?: unit else unit
            val from = countedFrom(snapshot.fetchedAt, range, metric)
            val points = values.mapIndexed { index, (at, value) ->
                val gap = gaps.getOrNull(index - 1)?.takeIf { it <= step } ?: step
                val end = at + unit
                val start = end - gap
                val isCut = index == 0 && from != null && start < from && from < end
                TrendPoint(at, start, end, value, end > snapshot.fetchedAt, isCut)
            }
            val breaks = gaps.indices.filter { gaps[it] > step }.map { it + 1 }.toSet()
            return Trend(points, breaks)
        }

        // The server counts back from this moment, not from midnight, so the first hour or day
        // it sends is only the end of one. Views by the day come from a table of whole days.
        private fun countedFrom(
            now: Instant,
            range: AnalyticsRange,
            metric: AnalyticsMetric,
        ): Instant? =
            when (range) {
                AnalyticsRange.DAY -> now - Duration.ofHours(24)
                AnalyticsRange.WEEK -> now - Duration.ofDays(7)
                AnalyticsRange.MONTH -> now - Duration.ofDays(30)
                AnalyticsRange.LIFETIME -> null
            }.takeIf { range.usesHourlyBuckets || metric != AnalyticsMetric.VIEWS }
    }
}

data class TrendAxis(val top: Int) {
    val middle: Int
        get() = top / 2

    companion object {
        private val steps = listOf(12, 16, 20, 30, 40, 50, 60, 80, 100)

        fun of(largest: Int): TrendAxis {
            if (largest <= 10) return TrendAxis(maxOf(2, largest + largest % 2))
            var magnitude = 1L
            while (steps.last() * magnitude < largest) magnitude *= 10
            val top = steps.first { it * magnitude >= largest } * magnitude
            return TrendAxis(top.coerceAtMost(Int.MAX_VALUE.toLong()).toInt())
        }
    }
}

class TrendCurve(private val xs: DoubleArray, private val ys: DoubleArray, breaks: Set<Int>) {
    private val joined = BooleanArray(xs.size) { it > 0 && it !in breaks }
    private val slopes = slopes()

    val first: Double
        get() = xs.first()

    val last: Double
        get() = xs.last()

    fun covers(x: Double): Boolean = xs.isNotEmpty() && x >= first && x <= last

    fun at(x: Double): Double {
        if (!covers(x)) return Double.NaN
        val found = xs.binarySearch(x)
        if (found >= 0) return ys[found]
        val right = -found - 1
        if (!joined[right]) return Double.NaN
        val left = right - 1
        val width = xs[right] - xs[left]
        val t = (x - xs[left]) / width
        val rest = 1 - t
        return ys[left] * (1 + 2 * t) * rest * rest +
            slopes[left] * width * t * rest * rest +
            ys[right] * t * t * (3 - 2 * t) - slopes[right] * width * t * t * rest
    }

    // Fritsch and Carlson's limits keep the curve inside its points, so it never draws a
    // peak nobody had or dips below zero.
    private fun slopes(): DoubleArray {
        val secants =
            DoubleArray((xs.size - 1).coerceAtLeast(0)) {
                if (joined[it + 1]) (ys[it + 1] - ys[it]) / (xs[it + 1] - xs[it]) else 0.0
            }
        val slopes =
            DoubleArray(xs.size) { index ->
                val before = if (index > 0 && joined[index]) secants[index - 1] else null
                val after = if (index < xs.lastIndex && joined[index + 1]) secants[index] else null
                when {
                    before == null -> after ?: 0.0
                    after == null -> before
                    before * after <= 0 -> 0.0
                    else -> (before + after) / 2
                }
            }
        secants.forEachIndexed { index, secant ->
            if (!joined[index + 1]) return@forEachIndexed
            if (secant == 0.0) {
                slopes[index] = 0.0
                slopes[index + 1] = 0.0
                return@forEachIndexed
            }
            val reach = hypot(slopes[index] / secant, slopes[index + 1] / secant)
            if (reach > 3) {
                slopes[index] *= 3 / reach
                slopes[index + 1] *= 3 / reach
            }
        }
        return slopes
    }
}

// The days the big number adds up. A range of days is its whole days, so the number, its name and
// what it is compared with are about the same ones, and the day still going on is counted apart.
// Without a whole first day it is the server's own total, which goes back from this very moment.
data class TrendWindow(
    val total: Int,
    val wholeDays: Int? = null,
    val sinceThen: TrendPoint? = null,
) {
    companion object {
        fun of(trend: Trend, range: AnalyticsRange, counted: Int): TrendWindow {
            val days =
                when (range) {
                    AnalyticsRange.WEEK -> 7
                    AnalyticsRange.MONTH -> 30
                    AnalyticsRange.DAY,
                    AnalyticsRange.LIFETIME -> return TrendWindow(counted)
                }
            val whole = trend.points.filter { it.isWhole }
            if (whole.size != days || trend.breaks.isNotEmpty() || trend.points.any { it.isCut }) {
                return TrendWindow(counted)
            }
            val sinceThen = trend.points.last().takeIf { it.isUnfinished && it.value > 0 }
            return TrendWindow(whole.sumOf { it.value }, days, sinceThen)
        }
    }
}

enum class TrendBaseline {
    WEEK_BEFORE,
    MONTH_BEFORE,
}

sealed interface TrendComparison {
    data class Percent(val change: Int, val baseline: TrendBaseline) : TrendComparison

    data class Count(val change: Int, val baseline: TrendBaseline) : TrendComparison

    data class Level(val baseline: TrendBaseline) : TrendComparison

    data class NoneBefore(val baseline: TrendBaseline) : TrendComparison

    data class DailyAverage(val value: Double) : TrendComparison

    companion object {
        private const val TOO_FEW_FOR_PERCENT = 20
        private const val WEEK = 7

        // Compares the number the window shows, so only a window of whole days has a before.
        fun of(
            range: AnalyticsRange,
            shown: Trend,
            window: TrendWindow,
            wider: Trend?,
        ): TrendComparison? {
            if (wider == null) return null
            return when (range) {
                AnalyticsRange.DAY -> {
                    val days = wider.points.filter { it.isWhole }.takeLast(WEEK)
                    val average = days.sumOf { it.value.toDouble() } / WEEK
                    DailyAverage(average).takeIf { days.size == WEEK && average > 0 }
                }
                AnalyticsRange.WEEK,
                AnalyticsRange.MONTH -> {
                    val before = before(shown, window.wholeDays ?: return null, wider)
                    val baseline =
                        if (range == AnalyticsRange.WEEK) TrendBaseline.WEEK_BEFORE
                        else TrendBaseline.MONTH_BEFORE
                    before?.let { between(window.total, it, baseline) }
                }
                AnalyticsRange.LIFETIME -> null
            }
        }

        private fun before(shown: Trend, length: Int, wider: Trend): Int? {
            val day = Duration.ofDays(1)
            val days =
                wider.points.filter { it.isWhole && it.end - day == it.start }.associateBy { it.at }
            return shown.points
                .filter { it.isWhole }
                .sumOf {
                    (days[it.at - day.multipliedBy(length.toLong())] ?: return null).value
                }
        }

        private fun between(now: Int, before: Int, baseline: TrendBaseline): TrendComparison? {
            val change = now - before
            return when {
                now == 0 && before == 0 -> null
                before == 0 -> NoneBefore(baseline)
                change == 0 -> Level(baseline)
                before < TOO_FEW_FOR_PERCENT -> Count(change, baseline)
                else -> {
                    val percent = (change * 100.0 / before).roundToInt()
                    if (percent == 0) Level(baseline) else Percent(percent, baseline)
                }
            }
        }
    }
}

object TrendLabels {
    fun candidates(trend: Trend, range: AnalyticsRange, zone: ZoneId): List<List<Int>> {
        val points = trend.points
        val last = points.lastIndex
        if (last < 0) return emptyList()
        fun every(step: Int) = (last downTo 0 step step).toList().reversed()
        val spread =
            when (range) {
                AnalyticsRange.DAY ->
                    listOf(3, 6, 12).map { hours ->
                        // The first two hours have no room to stand centred under their ticks.
                        points.indices.drop(2).filter {
                            points[it].at.atZone(zone).hour % hours == 0
                        }
                    }
                AnalyticsRange.WEEK -> listOf(1, 2, 3).map(::every)
                AnalyticsRange.MONTH -> listOf(7, 10, 15).map(::every)
                AnalyticsRange.LIFETIME ->
                    if (trend.spansMonths) months(points)
                    else listOf(4, 3, 2).map { every(((last + it - 1) / it).coerceAtLeast(1)) }
            }
        return (spread + listOf<List<Int>>(listOf(0, last).distinct(), listOf(last))).filter {
            it.isNotEmpty()
        }
    }

    private fun months(points: List<TrendPoint>): List<List<Int>> {
        fun month(index: Int) =
            points[index].at.atZone(ZoneOffset.UTC).let { it.year * 12 + it.monthValue }
        val firsts = points.indices.drop(1).filter { month(it) != month(it - 1) }
        return listOf(1, 2, 3, 6, 12, 24).map { step ->
            firsts.filter { (month(firsts.last()) - month(it)) % step == 0 }
        }
    }

    fun place(position: Float, width: Float, available: Float): Float =
        (position - width / 2).coerceIn(0f, (available - width).coerceAtLeast(0f))

    fun fitting(
        candidates: List<List<Int>>,
        positions: (Int) -> Float,
        widths: (Int) -> Float,
        gap: Float,
        available: Float,
    ): List<Int> =
        candidates.firstOrNull { indices ->
            var end = Float.NEGATIVE_INFINITY
            indices.all { index ->
                val start = place(positions(index), widths(index), available)
                val clear = start >= end + gap
                end = start + widths(index)
                clear
            }
        } ?: candidates.lastOrNull().orEmpty()
}

fun nearestIndex(positions: FloatArray, x: Float): Int {
    if (positions.isEmpty()) return -1
    val found = positions.binarySearch(x)
    if (found >= 0) return found
    val right = -found - 1
    if (right == 0) return 0
    if (right > positions.lastIndex) return positions.lastIndex
    return if (abs(positions[right] - x) < abs(x - positions[right - 1])) right else right - 1
}
