package so.cap.mobile.features.analytics

import java.time.Duration
import java.time.Instant
import kotlin.math.abs
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import so.cap.kit.AnalyticsBreakdowns
import so.cap.kit.AnalyticsCounts
import so.cap.kit.AnalyticsData
import so.cap.kit.AnalyticsMetric
import so.cap.kit.AnalyticsPoint
import so.cap.kit.AnalyticsRange
import so.cap.kit.AnalyticsSnapshot

class TrendShapeTest {
    private val today = Instant.parse("2026-12-23T00:00:00Z")

    private fun scene(
        days: List<Int>,
        range: AnalyticsRange = AnalyticsRange.WEEK,
        views: (Int) -> Int,
    ) =
        TrendScene(
            range,
            AnalyticsMetric.VIEWS,
            AnalyticsSnapshot(
                AnalyticsData(
                    capName = null,
                    counts = AnalyticsCounts(),
                    chart =
                        days.map {
                            AnalyticsPoint(
                                today.minus(Duration.ofDays(it.toLong())).toString(),
                                views = views(it),
                            )
                        },
                    breakdowns = AnalyticsBreakdowns(),
                ),
                fetchedAt = today.plus(Duration.ofHours(12)),
            ),
        )

    private val week = scene((7 downTo 0).toList()) { if (it == 3) 10 else 5 }
    private val month =
        scene((30 downTo 0).toList(), AnalyticsRange.MONTH) {
            if (it == 3) 10 else if (it > 7) 2 else 5
        }

    @Test
    fun theFirstLineRisesFromTheBaseline() {
        val shape = TrendShape()
        shape.retarget(week)
        shape.advance(0f)
        assertTrue(shape.heights.all { it == 0f })

        shape.advance(1f)
        week.positions.forEachIndexed { index, position ->
            assertEquals(week.heights[index], shape.heightAt(position), 0.01f)
        }
    }

    @Test
    fun aWiderRangeKeepsTheDaysItSharesWithTheOldOneWhereTheyWere() {
        val shape = TrendShape()
        shape.retarget(week)
        shape.advance(1f)
        shape.retarget(month)

        for (progress in listOf(0f, 0.25f, 0.5f, 0.75f, 1f)) {
            shape.advance(progress)
            val shared = shape.position(week.times[4])
            assertEquals("at $progress", 1f, shape.heightAt(shared), 0.05f)
            assertEquals(1f, shape.position(week.times.last()), 1e-3f)
        }
        assertEquals(month.start, shape.start, 1.0)
        assertEquals(month.end, shape.end, 1.0)
    }

    @Test
    fun theLineNeverStepsWhereOneRangeEndsAndTheOtherGoesOn() {
        for ((from, to) in listOf(week to month, month to week)) {
            val shape = TrendShape()
            shape.retarget(from)
            shape.advance(1f)
            shape.retarget(to)
            for (progress in listOf(0.1f, 0.3f, 0.5f, 0.7f, 0.9f)) {
                shape.advance(progress)
                val steepest = shape.heights.toList().zipWithNext { a, b -> abs(b - a) }.max()
                assertTrue("a step of $steepest at $progress", steepest < 0.1f)
            }
        }
    }

    @Test
    fun whereOnlyOneRangeHasDaysThoseAreWhatYouSee() {
        val shape = TrendShape()
        shape.retarget(month)
        shape.advance(1f)
        shape.retarget(week)
        shape.advance(0.5f)

        val before = shape.position(month.times[19])
        assertEquals(month.heights[19], shape.heightAt(before), 0.02f)
        assertTrue("on screen at $before", before in 0f..0.4f)
    }

    @Test
    fun hoursAndDaysTradePlacesWithoutSqueezingOneIntoTheOther() {
        val hours =
            awaitedScene(AnalyticsRange.DAY, AnalyticsMetric.VIEWS, today + Duration.ofHours(12))
        val shape = TrendShape()
        shape.retarget(week)
        shape.advance(1f)
        shape.retarget(hours)
        shape.advance(0.5f)

        assertFalse(shape.travels)
        assertEquals(hours.start, shape.start, 1.0)
        week.times.forEachIndexed { index, time ->
            assertEquals(week.positions[index], shape.oldPosition(time), 1e-3f)
            assertEquals(week.heights[index] / 2, shape.heightAt(week.positions[index]), 0.02f)
        }
    }

    @Test
    fun aChangePartwayThroughStartsFromWhatIsOnScreen() {
        val shape = TrendShape()
        shape.retarget(week)
        shape.advance(0.4f)
        val shown = shape.heights.copyOf()

        shape.retarget(month)
        shape.advance(0f)

        shown.forEachIndexed { index, height ->
            assertEquals(height, shape.heights[index], 1e-3f)
        }
    }

    @Test
    fun aMissingDayIsAGapAndADayOnItsOwnIsAPoint() {
        val gap = scene(listOf(7, 6, 5, 3, 1, 0)) { 5 }
        val shape = TrendShape()
        shape.retarget(gap)
        shape.advance(1f)

        assertTrue(shape.heightAt((gap.positions[2] + gap.positions[3]) / 2).isNaN())
        assertTrue(gap.isAlone(3))
        assertFalse(gap.isAlone(2))
        assertFalse(gap.isAlone(4))
    }

    @Test
    fun theHandStandsOnADayUntilTheFingerIsClearlyPastIt() {
        val positions = floatArrayOf(0f, 0.25f, 0.5f, 0.75f, 1f)
        fun visit(vararg fingers: Float) =
            fingers.asList().runningFold(-1) { held, finger -> gripped(finger, held, positions) }

        assertEquals(listOf(1, 1, 2, 2, 1), visit(0.25f, 0.38f, 0.4f, 0.37f, 0.35f).drop(1))
        assertEquals(listOf(0, 3, 4, 4), visit(-0.2f, 0.7f, 1.3f, 0.9f).drop(1))
        assertEquals(-1, gripped(0.5f, held = -1, floatArrayOf()))
    }

    @Test
    fun theLineIsOnlySureBetweenItsWholeDays() {
        val comments =
            TrendScene(AnalyticsRange.WEEK, AnalyticsMetric.COMMENTS, snapshot(week.times))

        assertEquals(week.times[0], week.began, 0.0)
        assertEquals(week.times[1], comments.began, 0.0)
        assertEquals(week.times[6], comments.finished, 0.0)
    }

    private fun snapshot(times: DoubleArray): AnalyticsSnapshot {
        val chart = times.map {
            AnalyticsPoint(Instant.ofEpochMilli(it.toLong()).toString(), comments = 2)
        }
        val data = AnalyticsData(null, AnalyticsCounts(), chart, AnalyticsBreakdowns())
        return AnalyticsSnapshot(data, today.plus(Duration.ofHours(12)))
    }

    @Test
    fun theAxisIsReadyBeforeTheNumbersAre() {
        val now = today.plus(Duration.ofHours(12))
        val awaited = awaitedScene(AnalyticsRange.WEEK, AnalyticsMetric.VIEWS, now)

        assertTrue(awaited.times.contentEquals(week.times))
        assertEquals(null, awaited.total)
        assertTrue(awaited.heights.all { it == 0f })
        assertEquals(25, awaitedScene(AnalyticsRange.DAY, AnalyticsMetric.VIEWS, now).times.size)
        assertEquals(31, awaitedScene(AnalyticsRange.MONTH, AnalyticsMetric.VIEWS, now).times.size)
    }

    @Test
    fun aSinglePointSitsInTheMiddle() {
        val one = scene(listOf(0)) { 12 }

        assertEquals(listOf(0.5f), one.positions.toList())
        assertTrue(one.isAlone(0))
    }

    @Test
    fun pinchingShowsLessTimeUpToTheSameEnd() {
        val shape = TrendShape()
        shape.retarget(month)
        shape.advance(1f, zoom = 2f)

        assertEquals(month.end, shape.end, 1.0)
        assertEquals((month.end - month.start) / 2, shape.end - shape.start, 1.0)
    }
}
