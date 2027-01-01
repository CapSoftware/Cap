package so.cap.mobile.features.analytics

import java.time.Instant
import org.junit.Assert.assertEquals
import org.junit.Test
import so.cap.kit.AnalyticsPoint

class TrendChartTest {
    @Test
    fun bucketsThatAreNotDatesAreDroppedAndTheRestAreInOrder() {
        val points =
            listOf(
                AnalyticsPoint("2026-11-30T00:00:00.000Z", views = 3, comments = 1),
                AnalyticsPoint("not a date", views = 9),
                AnalyticsPoint("2026-11-29T00:00:00Z", views = 5, comments = 2),
            )

        assertEquals(
            listOf(
                TrendPoint(Instant.parse("2026-11-29T00:00:00Z"), 2),
                TrendPoint(Instant.parse("2026-11-30T00:00:00Z"), 1),
            ),
            trendPoints(points, TrendMetric.Comments),
        )
    }

    @Test
    fun theAxisEndsOnARoundNumberAtOrAboveTheLargestValue() {
        assertEquals(TrendAxis(step = 1, top = 1), TrendAxis.of(0))
        assertEquals(TrendAxis(step = 2, top = 8), TrendAxis.of(7))
        assertEquals(TrendAxis(step = 50, top = 100), TrendAxis.of(95))
        assertEquals(TrendAxis(step = 500, top = 1000), TrendAxis.of(1000))
        assertEquals(listOf(0, 2, 4, 6, 8), TrendAxis.of(7).ticks)
    }

    @Test
    fun aTouchSelectsTheNearestPoint() {
        val positions = listOf(0f, 100f, 200f)

        assertEquals(0, nearestIndex(positions, -40f))
        assertEquals(1, nearestIndex(positions, 140f))
        assertEquals(2, nearestIndex(positions, 400f))
    }

    @Test
    fun atMostFourDatesAreLabelledFromFirstToLast() {
        assertEquals(emptyList<Int>(), labelIndices(0))
        assertEquals(listOf(0), labelIndices(1))
        assertEquals(listOf(0, 1, 2), labelIndices(3))
        assertEquals(listOf(0, 2, 4, 7), labelIndices(8))
        assertEquals(listOf(0, 29, 59, 89), labelIndices(90))
    }
}
