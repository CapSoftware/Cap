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
import so.cap.kit.nearestIndex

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
    fun theHandMovesWithTheFingerAndIsDrawnToThePoints() {
        val positions = floatArrayOf(0f, 0.5f, 1f)
        fun hand(finger: Float) = drawnIn(finger, nearestIndex(positions, finger), positions)

        assertEquals(listOf(0f, 0.5f, 1f), positions.map(::hand))
        assertTrue(abs(hand(0.6f) - 0.5f) < 0.03f)
        assertEquals(hand(0.2499f), hand(0.2501f), 2e-3f)
        val path = (0..100).map { hand(it / 100f) }
        assertEquals(path.sorted(), path)
        assertEquals(0f, hand(-0.2f), 0f)
        assertEquals(1f, hand(1.3f), 0f)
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
