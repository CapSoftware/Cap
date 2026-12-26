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
import so.cap.kit.TrendWindow

// The longer range a range is compared with.
internal val AnalyticsRange.wider: AnalyticsRange?
    get() =
        when (this) {
            AnalyticsRange.DAY,
            AnalyticsRange.WEEK -> AnalyticsRange.MONTH
            AnalyticsRange.MONTH -> AnalyticsRange.LIFETIME
            AnalyticsRange.LIFETIME -> null
        }

internal class TrendScene(
    val range: AnalyticsRange,
    val metric: AnalyticsMetric,
    snapshot: AnalyticsSnapshot,
    wider: AnalyticsSnapshot? = null,
    val isAwaited: Boolean = false,
) {
    val wider: Trend? = range.wider?.let { next -> wider?.let { Trend.of(it, next, metric) } }
    val trend =
        Trend.of(snapshot, range, metric).completedBy(this.wider).let {
            val hidesLostViews =
                range == AnalyticsRange.LIFETIME && metric == AnalyticsMetric.VIEWS && !isAwaited
            if (hidesLostViews) it.fromFirstKept(snapshot.fetchedAt) else it
        }
    val window = TrendWindow.of(trend, range, metric.total(snapshot.data.counts))
    val total: Int? = if (isAwaited) null else window.total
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

// One line at all times. Between ranges of days, every moment on screen moves from where the old
// line had it to where the new one does while the window of time slides, and where only one of the
// two has days, those are what you see. An hour and a day don't count the same thing, so between
// those the line changes shape where it stands.
internal class TrendShape {
    val heights = FloatArray(SAMPLES)
    var start = 0.0
        private set

    var end = 1.0
        private set

    var sureFrom = 0f
        private set

    var sureTo = 1f
        private set

    var travels = true
        private set

    private val old = FloatArray(SAMPLES)
    private var oldStart = 0.0
    private var oldEnd = 1.0
    private var oldFirst = 0f
    private var oldLast = 1f
    private var oldSureFrom = 0f
    private var oldSureTo = 1f
    private var scene: TrendScene? = null

    fun retarget(next: TrendScene) {
        val last = scene
        if (last == null) {
            start = next.start
            end = next.end
            heights.fill(0f)
            sureFrom = position(next.began)
            sureTo = position(next.finished)
        }
        travels = last == null || last.range.usesHourlyBuckets == next.range.usesHourlyBuckets
        heights.copyInto(old)
        oldStart = start
        oldEnd = end
        oldFirst = old.indexOfFirst { !it.isNaN() }.coerceAtLeast(0) / (SAMPLES - 1f)
        oldLast = old.indexOfLast { !it.isNaN() }.coerceAtLeast(0) / (SAMPLES - 1f)
        oldSureFrom = sureFrom
        oldSureTo = sureTo
        scene = next
    }

    fun advance(progress: Float, zoom: Float = 1f) {
        val scene = scene ?: return
        val p = progress.coerceIn(0f, 1f)
        val oldSpan = oldEnd - oldStart
        val newSpan = scene.end - scene.start
        val span =
            if (travels) oldSpan.pow(1.0 - p) * newSpan.pow(p.toDouble()) / zoom else newSpan / zoom
        end = if (travels) oldEnd + (scene.end - oldEnd) * p else scene.end
        start = end - span
        for (index in 0 until SAMPLES) {
            val time = start + span * index / (SAMPLES - 1)
            heights[index] =
                when {
                    p >= 1f -> scene.curve.at(settled(time, scene)).toFloat()
                    travels -> travelling(time, span, scene, p)
                    else -> mix(old[index], nearest(time, scene), p)
                }
        }
        sureFrom = sure(oldSureFrom, scene.began, p)
        sureTo = sure(oldSureTo, scene.finished, p)
    }

    private fun travelling(time: Double, span: Double, scene: TrendScene, p: Float): Float {
        val place = (time - oldStart) / (oldEnd - oldStart)
        var before = sample(old, place.toFloat().coerceIn(oldFirst, oldLast))
        var next = nearest(time, scene)
        val pastOld = maxOf(oldFirst - place, place - oldLast) * (oldEnd - oldStart) / span
        val pastNew = maxOf(scene.start - time, time - scene.end) / span
        if (pastOld > 0 && pastNew <= 0) before = mix(before, next, eased(pastOld))
        else if (pastNew > 0 && pastOld <= 0) next = mix(next, before, eased(pastNew))
        return mix(before, next, p)
    }

    private fun nearest(time: Double, scene: TrendScene): Float =
        scene.curve.at(time.coerceIn(scene.start, scene.end)).toFloat()

    private fun mix(from: Float, to: Float, part: Float): Float =
        when {
            from.isNaN() -> to
            to.isNaN() -> from
            else -> from + (to - from) * part
        }

    // How far the hand-over between the two lines has come, this far past the end of one.
    private fun eased(past: Double): Float {
        val t = (past / SOFT_EDGE).coerceIn(0.0, 1.0).toFloat()
        return t * t * (3 - 2 * t)
    }

    private fun sure(from: Float, to: Double, p: Float): Float {
        if (!travels) return from + (position(to) - from) * p
        val time = oldStart + (oldEnd - oldStart) * from
        return position(time + (to - time) * p)
    }

    private fun settled(time: Double, scene: TrendScene): Double =
        when {
            abs(time - scene.start) < ROUNDING_MILLIS -> scene.start
            abs(time - scene.end) < ROUNDING_MILLIS -> scene.end
            else -> time
        }

    fun position(time: Double): Float = ((time - start) / (end - start)).toFloat()

    // Where the range being left has this moment.
    fun oldPosition(time: Double): Float =
        if (travels) position(time) else ((time - oldStart) / (oldEnd - oldStart)).toFloat()

    fun heightAt(position: Float): Float = sample(heights, position)

    private fun sample(values: FloatArray, position: Float): Float {
        if (position < -EDGE || position > 1f + EDGE) return Float.NaN
        val place = position.coerceIn(0f, 1f) * (SAMPLES - 1)
        val left = place.toInt().coerceAtMost(SAMPLES - 2)
        return values[left] + (values[left + 1] - values[left]) * (place - left)
    }

    companion object {
        const val SAMPLES = 361
        private const val SOFT_EDGE = 0.12
        private const val EDGE = 1e-4f
        private const val ROUNDING_MILLIS = 1.0
    }
}
