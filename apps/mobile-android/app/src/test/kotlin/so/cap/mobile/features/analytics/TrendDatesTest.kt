package so.cap.mobile.features.analytics

import java.time.Duration
import java.time.Instant
import java.time.ZoneOffset
import java.time.format.DateTimeFormatter
import java.util.Locale
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import so.cap.kit.AnalyticsBreakdowns
import so.cap.kit.AnalyticsCounts
import so.cap.kit.AnalyticsData
import so.cap.kit.AnalyticsMetric
import so.cap.kit.AnalyticsPoint
import so.cap.kit.AnalyticsRange
import so.cap.kit.AnalyticsSnapshot
import so.cap.kit.TrendLabels

class TrendDatesTest {
    private val now = Instant.parse("2026-12-23T09:20:00Z")

    private fun scene(range: AnalyticsRange, count: Int, step: Duration): TrendScene {
        val last = Instant.ofEpochMilli(now.toEpochMilli() / step.toMillis() * step.toMillis())
        val chart =
            List(count) {
                AnalyticsPoint(last.minus(step.multipliedBy(count - 1L - it)).toString(), views = 3)
            }
        val data = AnalyticsData(null, AnalyticsCounts(), chart, AnalyticsBreakdowns())
        return TrendScene(range, AnalyticsMetric.VIEWS, AnalyticsSnapshot(data, now))
    }

    private val day = Duration.ofDays(1)
    private val scenes =
        listOf(
            scene(AnalyticsRange.DAY, 25, Duration.ofHours(1)),
            scene(AnalyticsRange.WEEK, 8, day),
            scene(AnalyticsRange.MONTH, 31, day),
            scene(AnalyticsRange.LIFETIME, 45, day),
            scene(AnalyticsRange.LIFETIME, 300, day),
        )

    private fun row(scene: TrendScene, space: DateSpace, letter: Float): DateRow {
        val pattern =
            when {
                scene.range == AnalyticsRange.DAY -> "h a"
                scene.range == AnalyticsRange.WEEK -> "EEE"
                scene.trend.spansMonths -> "MMM"
                else -> "MMM d"
            }
        val format = DateTimeFormatter.ofPattern(pattern, Locale.US).withZone(ZoneOffset.UTC)
        val names = scene.trend.points.map { format.format(it.at) }
        val shown =
            TrendLabels.fitting(
                TrendLabels.candidates(scene.trend, scene.range, ZoneOffset.UTC),
                positions = { space.left + space.plot * scene.positions[it] },
                widths = { names[it].length * letter },
                gap = space.gap,
                available = space.width,
            )
        return DateRow(
            shown.map(names::get),
            DoubleArray(shown.size) { scene.times[shown[it]] },
            FloatArray(shown.size) { names[shown[it]].length * letter },
        )
    }

    @Test
    fun noDateIsEverDrawnOnAnotherWhileOneRangeTurnsIntoTheNext() {
        for (width in listOf(312f, 380f, 640f)) for (letter in listOf(6.5f, 10f, 14f)) {
            val space = DateSpace(left = 7f, plot = width - 44f, width, gap = 12f)
            for (from in scenes) for (to in scenes) {
                if (from === to) continue
                val shape = TrendShape()
                shape.retarget(from)
                shape.advance(1f)
                shape.retarget(to)
                val before = row(from, space, letter)
                val after = row(to, space, letter)
                for (step in 0..200) {
                    val settled = step / 200f
                    shape.advance(settled)
                    val isNarrowing = shape.travels && to.end - to.start < from.end - from.start
                    val dates = placedDates(after, before, shape, space, settled, isNarrowing)
                    val place = "${from.range} to ${to.range} at $settled, $width wide, $letter"
                    for (one in dates) for (other in dates) {
                        if (one === other) continue
                        assertTrue(
                            "$place: ${one.name(before, after)} and ${other.name(before, after)}",
                            one.roomTo(other) >= 4f - 0.01f,
                        )
                    }
                }
                val settled = placedDates(after, null, shape, space, 1f, false)
                assertEquals(after.names, settled.map { it.name(before, after) })
                assertTrue(settled.all { it.alpha == 1f })
            }
        }
    }

    private fun PlacedDate.name(before: DateRow, after: DateRow) =
        (if (isOld) before else after).names[index]

    @Test
    fun aLabelIsGoneBeforeTheOneThatTakesItsPlaceShows() {
        for (step in 0..200) {
            val settled = step / 200f
            assertTrue("at $settled", leaving(settled) == 0f || arriving(settled) == 0f)
        }
        assertEquals(1f, leaving(0f), 0f)
        assertEquals(1f, arriving(1f), 0f)
    }
}
