package so.cap.mobile.features.analytics

import java.time.Duration
import java.time.Instant
import java.time.temporal.ChronoUnit
import kotlin.math.abs
import kotlin.math.pow
import so.cap.kit.AnalyticsBreakdowns
import so.cap.kit.AnalyticsCounts
import so.cap.kit.AnalyticsData
import so.cap.kit.AnalyticsMetric
import so.cap.kit.AnalyticsPoint
import so.cap.kit.AnalyticsRange
import so.cap.kit.AnalyticsSnapshot
import so.cap.kit.Trend
import so.cap.kit.TrendAxis
import so.cap.kit.TrendCurve

internal class TrendScene(
    val range: AnalyticsRange,
    val metric: AnalyticsMetric,
    snapshot: AnalyticsSnapshot,
    val isAwaited: Boolean = false,
) {
    val total: Int? = if (isAwaited) null else metric.total(snapshot.data.counts)
    val trend =
        Trend.of(snapshot, range, metric).let {
            val hidesLostViews =
                range == AnalyticsRange.LIFETIME && metric == AnalyticsMetric.VIEWS && !isAwaited
            if (hidesLostViews) it.fromFirstKept(snapshot.fetchedAt) else it
        }
    val axis = TrendAxis.of(trend.largest)
    val times = DoubleArray(trend.points.size) { trend.points[it].at.toEpochMilli().toDouble() }
    val heights = FloatArray(trend.points.size) { trend.points[it].value.toFloat() / axis.top }
    val curve =
        TrendCurve(times, DoubleArray(heights.size) { heights[it].toDouble() }, trend.breaks)
    val start: Double
    val end: Double
    val positions: FloatArray

    // The last point is still being counted and the first can be the end of a day, so the line
    // is only sure between the whole ones.
    val began: Double
    val finished: Double

    init {
        val lone = times.singleOrNull()
        val margin = Duration.ofHours(12).toMillis()
        start = if (lone != null) lone - margin else times.firstOrNull() ?: 0.0
        end = if (lone != null) lone + margin else times.lastOrNull() ?: 1.0
        val isCut = times.size > 1 && trend.points.first().isCut
        began = if (isCut) times[1] else start
        val isCounting = times.size > 1 && trend.points.last().isUnfinished
        finished = if (isCounting) times[times.lastIndex - 1] else end
        positions = FloatArray(times.size) { ((times[it] - start) / (end - start)).toFloat() }
    }

    fun isAlone(index: Int): Boolean =
        (index == 0 || index in trend.breaks) &&
            (index == trend.points.lastIndex || index + 1 in trend.breaks)
}

// The time a range covers before its numbers arrive: the buckets the server is about to send.
internal fun awaitedScene(
    range: AnalyticsRange,
    metric: AnalyticsMetric,
    now: Instant,
): TrendScene {
    val (unit, count) =
        when (range) {
            AnalyticsRange.DAY -> ChronoUnit.HOURS to 25
            AnalyticsRange.WEEK -> ChronoUnit.DAYS to 8
            AnalyticsRange.MONTH,
            AnalyticsRange.LIFETIME -> ChronoUnit.DAYS to 31
        }
    val last = now.truncatedTo(unit)
    val chart = List(count) { AnalyticsPoint(last.minus((count - 1L - it), unit).toString()) }
    val data = AnalyticsData(null, AnalyticsCounts(), chart, AnalyticsBreakdowns())
    return TrendScene(range, metric, AnalyticsSnapshot(data, now), isAwaited = true)
}

// One line at all times. While it changes, every moment on screen moves from where the old
// line had it to where the new one does, and the window of time slides between the two ranges.
// Beyond the end of either line its last height stands in, so the two always meet.
internal class TrendShape {
    val heights = FloatArray(SAMPLES)
    var start = 0.0
        private set

    var end = 1.0
        private set

    private val old = FloatArray(SAMPLES)
    private var oldStart = 0.0
    private var oldEnd = 1.0
    private var oldFirst = 0f
    private var oldLast = 1f
    private var scene: TrendScene? = null

    fun retarget(next: TrendScene) {
        if (scene == null) {
            start = next.start
            end = next.end
            heights.fill(0f)
        }
        heights.copyInto(old)
        oldStart = start
        oldEnd = end
        oldFirst = old.indexOfFirst { !it.isNaN() }.coerceAtLeast(0) / (SAMPLES - 1f)
        oldLast = old.indexOfLast { !it.isNaN() }.coerceAtLeast(0) / (SAMPLES - 1f)
        scene = next
    }

    fun advance(progress: Float, zoom: Float = 1f) {
        val scene = scene ?: return
        val p = progress.coerceIn(0f, 1f)
        val oldSpan = oldEnd - oldStart
        val newSpan = scene.end - scene.start
        val span = oldSpan.pow(1.0 - p) * newSpan.pow(p.toDouble()) / zoom
        end = oldEnd + (scene.end - oldEnd) * p
        start = end - span
        for (index in 0 until SAMPLES) {
            val time = start + span * index / (SAMPLES - 1)
            heights[index] =
                if (p >= 1f) scene.curve.at(settled(time, scene)).toFloat()
                else {
                    val next = scene.curve.at(time.coerceIn(scene.start, scene.end)).toFloat()
                    val before = oldAt(time)
                    when {
                        before.isNaN() -> next
                        next.isNaN() -> before
                        else -> before + (next - before) * p
                    }
                }
        }
    }

    private fun settled(time: Double, scene: TrendScene): Double =
        when {
            abs(time - scene.start) < ROUNDING_MILLIS -> scene.start
            abs(time - scene.end) < ROUNDING_MILLIS -> scene.end
            else -> time
        }

    fun position(time: Double): Float = ((time - start) / (end - start)).toFloat()

    fun heightAt(position: Float): Float = sample(heights, position)

    private fun oldAt(time: Double): Float =
        sample(
            old,
            ((time - oldStart) / (oldEnd - oldStart)).toFloat().coerceIn(oldFirst, oldLast),
        )

    private fun sample(values: FloatArray, position: Float): Float {
        if (position < -EDGE || position > 1f + EDGE) return Float.NaN
        val place = position.coerceIn(0f, 1f) * (SAMPLES - 1)
        val left = place.toInt().coerceAtMost(SAMPLES - 2)
        return values[left] + (values[left + 1] - values[left]) * (place - left)
    }

    companion object {
        const val SAMPLES = 361
        private const val EDGE = 1e-4f
        private const val ROUNDING_MILLIS = 1.0
    }
}
