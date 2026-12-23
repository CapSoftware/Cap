package so.cap.kit

import java.time.Duration
import java.time.Instant
import java.time.ZoneId
import java.time.ZoneOffset
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class TrendTest {
    private val now = Instant.parse("2026-12-23T12:30:00Z")
    private val today = Instant.parse("2026-12-23T00:00:00Z")

    private fun daysAgo(days: Int) = today.minus(Duration.ofDays(days.toLong()))

    private fun snapshot(points: List<AnalyticsPoint>, total: Int = points.sumOf { it.views }) =
        AnalyticsSnapshot(
            AnalyticsData(
                capName = null,
                counts = AnalyticsCounts(views = total),
                chart = points,
                breakdowns = AnalyticsBreakdowns(),
            ),
            fetchedAt = now,
        )

    private fun daily(days: Int, views: (Int) -> Int) =
        snapshot((days downTo 0).map { AnalyticsPoint(daysAgo(it).toString(), views = views(it)) })

    private fun views(snapshot: AnalyticsSnapshot, range: AnalyticsRange) =
        Trend.of(snapshot, range, AnalyticsMetric.VIEWS)

    private fun compare(
        range: AnalyticsRange,
        current: AnalyticsSnapshot,
        wider: AnalyticsSnapshot?,
    ) = TrendComparison.of(range, AnalyticsMetric.VIEWS, current, wider)

    @Test
    fun bucketsThatAreNotDatesAreDroppedAndTheRestAreInOrder() {
        val trend =
            Trend.of(
                snapshot(
                    listOf(
                        AnalyticsPoint("2026-11-30T00:00:00.000Z", views = 3, comments = 1),
                        AnalyticsPoint("not a date", views = 9),
                        AnalyticsPoint("2026-11-29T00:00:00Z", views = 5, comments = 2),
                    )
                ),
                AnalyticsRange.WEEK,
                AnalyticsMetric.COMMENTS,
            )

        assertEquals(listOf(2, 1), trend.points.map { it.value })
        assertEquals(Instant.parse("2026-11-29T00:00:00Z"), trend.points.first().start)
        assertEquals(Instant.parse("2026-11-30T00:00:00Z"), trend.points.first().end)
        assertEquals(emptySet<Int>(), trend.breaks)
    }

    @Test
    fun theDayInProgressIsUnfinished() {
        val points = views(daily(7) { 4 }, AnalyticsRange.WEEK).points

        assertEquals(8, points.size)
        assertTrue(points.last().isUnfinished)
        assertFalse(points.dropLast(1).any { it.isUnfinished })
    }

    @Test
    fun aMissingDayBreaksTheLine() {
        val points = listOf(5, 4, 2, 1).map { AnalyticsPoint(daysAgo(it).toString(), views = 1) }

        assertEquals(setOf(2), views(snapshot(points), AnalyticsRange.WEEK).breaks)
    }

    @Test
    fun anAllTimePointCoversEveryDayTheServerAddedUp() {
        val points =
            listOf(22, 15, 8, 1, 0).map { AnalyticsPoint(daysAgo(it).toString(), views = 7) }
        val trend = views(snapshot(points), AnalyticsRange.LIFETIME)

        assertEquals(daysAgo(28), trend.points.first().start)
        assertEquals(daysAgo(21), trend.points.first().end)
        assertEquals(daysAgo(14), trend.points[2].start)
        assertEquals(daysAgo(0), trend.points.last().start)
        assertEquals(emptySet<Int>(), trend.breaks)
    }

    @Test
    fun aTiedPeakIsNotTheBusiest() {
        assertEquals(6, views(daily(7) { if (it == 1) 9 else it }, AnalyticsRange.WEEK).busiest)
        assertNull(views(daily(7) { 3 }, AnalyticsRange.WEEK).busiest)
        assertNull(views(daily(7) { 0 }, AnalyticsRange.WEEK).busiest)
    }

    @Test
    fun theAxisEndsOnARoundEvenNumberAtOrAboveTheLargestValue() {
        val tops =
            listOf(0, 1, 2, 3, 7, 10, 11, 12, 13, 95, 101, 121, 1000, 1001, 1840, 1_234_567)
                .associateWith { TrendAxis.of(it).top }

        assertEquals(
            mapOf(
                0 to 2,
                1 to 2,
                2 to 2,
                3 to 4,
                7 to 8,
                10 to 10,
                11 to 12,
                12 to 12,
                13 to 16,
                95 to 100,
                101 to 120,
                121 to 160,
                1000 to 1000,
                1001 to 1200,
                1840 to 2000,
                1_234_567 to 1_600_000,
            ),
            tops,
        )
        assertEquals(60, TrendAxis.of(101).middle)
        assertEquals(Int.MAX_VALUE, TrendAxis.of(Int.MAX_VALUE).top)
    }

    @Test
    fun theCurveMeetsEveryPointAndStaysBetweenThem() {
        val xs = DoubleArray(8) { it.toDouble() }
        val ys = doubleArrayOf(0.0, 0.0, 9.0, 1.0, 1.0, 40.0, 2.0, 0.0)
        val curve = TrendCurve(xs, ys, emptySet())

        xs.indices.forEach { assertEquals(ys[it], curve.at(xs[it]), 1e-9) }
        for (sample in 0..700) {
            val x = sample / 100.0
            val left = x.toInt().coerceAtMost(6)
            val low = minOf(ys[left], ys[left + 1])
            val high = maxOf(ys[left], ys[left + 1])
            assertTrue("$x gave ${curve.at(x)}", curve.at(x) in low - 1e-9..high + 1e-9)
        }
    }

    @Test
    fun theCurveHasNothingToDrawInAGapOrPastItsEnds() {
        val curve = TrendCurve(doubleArrayOf(0.0, 1.0, 4.0), doubleArrayOf(1.0, 2.0, 3.0), setOf(2))

        assertTrue(curve.at(2.0).isNaN())
        assertTrue(curve.at(-0.1).isNaN())
        assertTrue(curve.at(4.1).isNaN())
        assertEquals(1.5, curve.at(0.5), 1e-9)
        assertEquals(3.0, curve.at(4.0), 1e-9)
    }

    @Test
    fun aWeekIsComparedWithTheSevenWholeDaysBeforeIt() {
        val month = daily(30) { if (it == 0) 5 else if (it <= 7) 28 else 25 }
        val week = daily(7) { if (it == 0) 5 else 28 }

        assertEquals(
            TrendComparison.Percent(12, TrendBaseline.WEEK_BEFORE),
            compare(AnalyticsRange.WEEK, week, month),
        )
    }

    @Test
    fun smallNumbersAreComparedInFullNotAsAPercentage() {
        val month = daily(30) { if (it in 1..3) 1 else if (it == 9) 2 else 0 }
        val week = daily(7) { if (it in 1..3) 1 else 0 }

        assertEquals(
            TrendComparison.Count(1, TrendBaseline.WEEK_BEFORE),
            compare(AnalyticsRange.WEEK, week, month),
        )
    }

    @Test
    fun aComparisonSaysWhenNothingCameBeforeOrNothingChanged() {
        assertEquals(
            TrendComparison.NoneBefore(TrendBaseline.WEEK_BEFORE),
            compare(AnalyticsRange.WEEK, daily(7) { 2 }, daily(30) { if (it <= 7) 2 else 0 }),
        )
        assertEquals(
            TrendComparison.Level(TrendBaseline.WEEK_BEFORE),
            compare(AnalyticsRange.WEEK, daily(7) { 2 }, daily(30) { 2 }),
        )
        assertNull(compare(AnalyticsRange.WEEK, daily(7) { 0 }, daily(30) { 0 }))
    }

    @Test
    fun aWeekHasNoComparisonWithoutTheDaysBeforeIt() {
        assertNull(compare(AnalyticsRange.WEEK, daily(7) { 2 }, null))
        assertNull(compare(AnalyticsRange.WEEK, daily(7) { 2 }, daily(10) { 2 }))
    }

    @Test
    fun aDayIsSetAgainstTheWeeksDailyAverage() {
        val day =
            snapshot(
                (24 downTo 0).map {
                    AnalyticsPoint(
                        Instant.parse("2026-12-23T12:00:00Z")
                            .minus(Duration.ofHours(it.toLong()))
                            .toString(),
                        views = 1,
                    )
                }
            )

        assertEquals(
            TrendComparison.DailyAverage(20.0),
            compare(AnalyticsRange.DAY, day, daily(7) { if (it == 0) 3 else 20 }),
        )
    }

    @Test
    fun aMonthIsComparedWithTheMonthBeforeWhenAllTimeStillHasDays() {
        assertEquals(
            TrendComparison.Percent(-50, TrendBaseline.MONTH_BEFORE),
            compare(AnalyticsRange.MONTH, daily(30) { 5 }, daily(90) { if (it <= 30) 5 else 10 }),
        )
        assertNull(compare(AnalyticsRange.MONTH, daily(30) { 5 }, daily(40) { 5 }))
    }

    @Test
    fun aMonthIsComparedWithTheAverageOnceAllTimeIsAddedUp() {
        val weeks = (52 downTo 0).map { AnalyticsPoint(daysAgo(it * 7).toString(), views = 70) }
        val month = daily(30) { 20 }

        assertEquals(
            TrendComparison.Percent(120, TrendBaseline.AVERAGE_MONTH),
            compare(AnalyticsRange.MONTH, month, snapshot(weeks)),
        )
    }

    @Test
    fun aTouchSelectsTheNearestPoint() {
        val positions = floatArrayOf(0f, 100f, 200f)

        assertEquals(0, nearestIndex(positions, -40f))
        assertEquals(1, nearestIndex(positions, 140f))
        assertEquals(1, nearestIndex(positions, 100f))
        assertEquals(2, nearestIndex(positions, 400f))
        assertEquals(-1, nearestIndex(floatArrayOf(), 4f))
    }

    @Test
    fun labelsThinOutUntilNoneCollide() {
        val trend = views(daily(7) { 1 }, AnalyticsRange.WEEK)
        val candidates = TrendLabels.candidates(trend, AnalyticsRange.WEEK, ZoneOffset.UTC)
        fun shown(width: Float) =
            TrendLabels.fitting(candidates, { it * 40f }, { width }, gap = 8f, available = 280f)

        assertEquals((0..7).toList(), shown(20f))
        assertEquals(listOf(1, 4, 7), shown(60f))
        assertEquals(listOf(0, 7), shown(110f))
        assertEquals(listOf(7), shown(200f))
        for (width in 10..280 step 5) {
            val spans =
                shown(width.toFloat()).map { TrendLabels.place(it * 40f, width.toFloat(), 280f) }
            assertTrue(spans.zipWithNext { a, b -> b - a >= width + 8f }.all { it })
            assertTrue(spans.all { it >= 0f && it + width <= 280f })
        }
    }

    @Test
    fun hoursAreLabelledOnTheClockWhereThePhoneIs() {
        val hours =
            snapshot(
                (24 downTo 0).map {
                    AnalyticsPoint(
                        Instant.parse("2026-12-23T12:00:00Z")
                            .minus(Duration.ofHours(it.toLong()))
                            .toString()
                    )
                }
            )
        val zone = ZoneId.of("America/New_York")
        val trend = views(hours, AnalyticsRange.DAY)
        val six = TrendLabels.candidates(trend, AnalyticsRange.DAY, zone)[1]

        assertEquals(
            listOf(12, 18, 0, 6),
            six.map { trend.points[it].at.atZone(zone).hour },
        )
    }

    @Test
    fun aLongHistoryIsLabelledWhereMonthsStartAndAtEvenSteps() {
        val trend = views(daily(214) { 1 }, AnalyticsRange.LIFETIME)
        val candidates =
            TrendLabels.candidates(trend, AnalyticsRange.LIFETIME, ZoneOffset.UTC).map { indices ->
                indices.map { trend.points[it].at.toString().take(10) }
            }

        assertEquals((6..12).map { "2026-%02d-01".format(it) }, candidates[0])
        assertEquals((6..12 step 2).map { "2026-%02d-01".format(it) }, candidates[1])
        assertEquals(listOf("2026-06-01", "2026-09-01", "2026-12-01"), candidates[2])
    }

    @Test
    fun nothingToShowNeedsNoLabels() {
        assertEquals(
            emptyList<List<Int>>(),
            TrendLabels.candidates(Trend(emptyList()), AnalyticsRange.WEEK, ZoneOffset.UTC),
        )
        val one = views(snapshot(listOf(AnalyticsPoint(today.toString()))), AnalyticsRange.WEEK)
        assertEquals(
            listOf(0),
            TrendLabels.candidates(one, AnalyticsRange.WEEK, ZoneOffset.UTC).first(),
        )
    }

    @Test
    fun aSnapshotKeepsItsAge() {
        val saved = snapshot(listOf(AnalyticsPoint(today.toString(), views = 3)))

        assertEquals(
            saved,
            CapJson.json.decodeFromString<AnalyticsSnapshot>(CapJson.json.encodeToString(saved)),
        )
    }
}
