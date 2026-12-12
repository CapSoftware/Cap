package so.cap.mobile.features.analytics

import android.text.format.DateFormat
import androidx.annotation.StringRes
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.awaitHorizontalTouchSlopOrCancellation
import androidx.compose.foundation.gestures.horizontalDrag
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.PathEffect
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.drawText
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.unit.dp
import java.text.NumberFormat
import java.time.Instant
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.util.Locale
import kotlin.math.abs
import kotlin.math.ceil
import kotlin.math.log10
import kotlin.math.pow
import kotlin.math.sqrt
import so.cap.kit.AnalyticsPoint
import so.cap.kit.AnalyticsRange
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.capCardBackground
import so.cap.mobile.designsystem.monospacedDigit

internal enum class TrendMetric(@StringRes val title: Int) {
    Views(R.string.analytics_views),
    Comments(R.string.analytics_comments),
    Reactions(R.string.analytics_reactions);

    fun value(point: AnalyticsPoint): Int =
        when (this) {
            Views -> point.views
            Comments -> point.comments
            Reactions -> point.reactions
        }
}

internal data class TrendPoint(val date: Instant, val value: Int)

internal fun trendPoints(points: List<AnalyticsPoint>, metric: TrendMetric): List<TrendPoint> =
    points
        .mapNotNull { point -> point.date?.let { TrendPoint(it, metric.value(point)) } }
        .distinctBy { it.date }
        .sortedBy { it.date }

internal data class TrendAxis(val step: Int, val top: Int) {
    val ticks: List<Int>
        get() = (0..top step step).toList()

    companion object {
        fun of(largest: Int): TrendAxis {
            val rough = largest.coerceAtLeast(1) / 4.0
            val magnitude = 10.0.pow(log10(rough).toInt().coerceAtLeast(0))
            val step = listOf(1, 2, 5, 10).map { (it * magnitude).toInt() }.first { it >= rough }
            return TrendAxis(step, step * ceil(largest.coerceAtLeast(1) / step.toDouble()).toInt())
        }
    }
}

internal fun nearestIndex(positions: List<Float>, x: Float): Int =
    positions.indices.minBy { abs(positions[it] - x) }

internal fun labelIndices(count: Int): List<Int> {
    val shown = minOf(4, count)
    if (shown <= 1) return List(shown) { 0 }
    return (0 until shown).map { it * (count - 1) / (shown - 1) }.distinct()
}

private fun bucketFormatter(range: AnalyticsRange, skeleton: String): DateTimeFormatter {
    val locale = Locale.getDefault()
    val pattern =
        DateFormat.getBestDateTimePattern(
            locale,
            if (range.usesHourlyBuckets) skeleton else "MMMd",
        )
    return DateTimeFormatter.ofPattern(pattern, locale).withZone(ZoneId.systemDefault())
}

@Composable
internal fun TrendCard(
    points: List<AnalyticsPoint>,
    range: AnalyticsRange,
    modifier: Modifier = Modifier,
) {
    var metric by rememberSaveable { mutableStateOf(TrendMetric.Views) }
    val trend = remember(points, metric) { trendPoints(points, metric) }
    var selected by remember(trend) { mutableStateOf<Int?>(null) }
    val haptics = LocalHapticFeedback.current
    val title = stringResource(metric.title)
    val subtitleFormat = remember(range) { bucketFormatter(range, "jm") }
    Column(
        modifier = modifier.fillMaxWidth().capCardBackground().padding(16.dp),
        verticalArrangement = Arrangement.spacedBy(14.dp),
    ) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                Text(title, style = CapType.headline)
                val point = selected?.let(trend::getOrNull)
                Text(
                    text =
                        if (point == null) {
                            stringResource(R.string.analytics_over_time)
                        } else {
                            stringResource(
                                R.string.analytics_point,
                                NumberFormat.getIntegerInstance().format(point.value),
                                subtitleFormat.format(point.date),
                            )
                        },
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    style = CapType.subheadline.monospacedDigit(),
                )
            }
            MetricPicker(metric, onSelect = { metric = it })
        }
        if (trend.isEmpty()) {
            Box(Modifier.fillMaxWidth().heightIn(min = 180.dp), Alignment.Center) {
                Text(
                    text = stringResource(R.string.analytics_no_activity),
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    style = CapType.subheadline,
                )
            }
        } else {
            val label = stringResource(R.string.analytics_chart_label, title)
            TrendChart(
                points = trend,
                range = range,
                selected = selected,
                onSelect = { index ->
                    if (index != selected) {
                        selected = index
                        if (index != null) {
                            haptics.performHapticFeedback(HapticFeedbackType.SegmentTick)
                        }
                    }
                },
                modifier =
                    Modifier.fillMaxWidth().height(200.dp).semantics { contentDescription = label },
            )
        }
    }
}

@Composable
private fun MetricPicker(metric: TrendMetric, onSelect: (TrendMetric) -> Unit) {
    var expanded by remember { mutableStateOf(false) }
    Box {
        TextButton(onClick = { expanded = true }) {
            Text(stringResource(metric.title))
            Spacer(Modifier.width(4.dp))
            Icon(
                painterResource(R.drawable.ic_cap_chevron_down),
                contentDescription = null,
                modifier = Modifier.size(16.dp),
            )
        }
        DropdownMenu(expanded = expanded, onDismissRequest = { expanded = false }) {
            TrendMetric.entries.forEach { option ->
                DropdownMenuItem(
                    text = { Text(stringResource(option.title)) },
                    onClick = {
                        expanded = false
                        onSelect(option)
                    },
                    leadingIcon = {
                        if (option == metric) {
                            Icon(painterResource(R.drawable.ic_check), contentDescription = null)
                        }
                    },
                )
            }
        }
    }
}

@Composable
private fun TrendChart(
    points: List<TrendPoint>,
    range: AnalyticsRange,
    selected: Int?,
    onSelect: (Int?) -> Unit,
    modifier: Modifier = Modifier,
) {
    val measurer = rememberTextMeasurer()
    val accent = MaterialTheme.colorScheme.primary
    val secondary = MaterialTheme.colorScheme.onSurfaceVariant
    val labelStyle = CapType.caption2.copy(color = secondary).monospacedDigit()
    val axis = remember(points) { TrendAxis.of(points.maxOf { it.value }) }
    val axisFormat = remember(range) { bucketFormatter(range, "j") }
    val numbers = remember { NumberFormat.getIntegerInstance() }
    val select by rememberUpdatedState(onSelect)
    val start = points.first().date.toEpochMilli()
    val span = points.last().date.toEpochMilli() - start
    fun xs(left: Float, right: Float): List<Float> = points.map {
        if (span == 0L) (left + right) / 2
        else left + (right - left) * (it.date.toEpochMilli() - start) / span
    }
    Canvas(
        modifier.pointerInput(points) {
            awaitEachGesture {
                val positions = xs(CHART_LEFT.toPx(), size.width - CHART_RIGHT.toPx())
                val down = awaitFirstDown()
                select(nearestIndex(positions, down.position.x))
                val drag =
                    awaitHorizontalTouchSlopOrCancellation(down.id) { change, _ ->
                        select(nearestIndex(positions, change.position.x))
                        change.consume()
                    }
                if (drag != null) {
                    horizontalDrag(drag.id) { change ->
                        select(nearestIndex(positions, change.position.x))
                        change.consume()
                    }
                }
                select(null)
            }
        }
    ) {
        val left = CHART_LEFT.toPx()
        val right = size.width - CHART_RIGHT.toPx()
        val top = CHART_TOP.toPx()
        val bottom = size.height - CHART_BOTTOM.toPx()
        fun y(value: Int) = bottom - (bottom - top) * value / axis.top
        val dash = PathEffect.dashPathEffect(floatArrayOf(2.dp.toPx(), 3.dp.toPx()))
        axis.ticks.forEach { tick ->
            val lineY = y(tick)
            drawLine(
                color = secondary.copy(alpha = 0.3f),
                start = Offset(left, lineY),
                end = Offset(right, lineY),
                strokeWidth = 0.5.dp.toPx(),
                pathEffect = dash,
            )
            val text = measurer.measure(numbers.format(tick), labelStyle)
            drawText(
                text,
                topLeft =
                    Offset(
                        left - 6.dp.toPx() - text.size.width,
                        lineY - text.size.height / 2f,
                    ),
            )
        }
        val positions = xs(left, right)
        val offsets = points.mapIndexed { index, point -> Offset(positions[index], y(point.value)) }
        if (offsets.size == 1) {
            drawCircle(accent, radius = 4.dp.toPx(), center = offsets.first())
        } else {
            val line = monotonePath(offsets)
            val area =
                monotonePath(offsets).apply {
                    lineTo(offsets.last().x, bottom)
                    lineTo(offsets.first().x, bottom)
                    close()
                }
            drawPath(
                area,
                Brush.verticalGradient(
                    listOf(accent.copy(alpha = 0.35f), accent.copy(alpha = 0.02f)),
                    startY = top,
                    endY = bottom,
                ),
            )
            drawPath(line, accent, style = Stroke(width = 2.5.dp.toPx(), cap = StrokeCap.Round))
        }
        labelIndices(points.size).forEach { index ->
            val text = measurer.measure(axisFormat.format(points[index].date), labelStyle)
            val x =
                (positions[index] - text.size.width / 2f).coerceIn(
                    0f,
                    (size.width - text.size.width).coerceAtLeast(0f),
                )
            drawText(text, topLeft = Offset(x, bottom + 4.dp.toPx()))
        }
        val chosen = selected?.let(offsets::getOrNull) ?: return@Canvas
        drawLine(
            color = secondary.copy(alpha = 0.5f),
            start = Offset(chosen.x, top),
            end = Offset(chosen.x, bottom),
            strokeWidth = 1.dp.toPx(),
            pathEffect = PathEffect.dashPathEffect(floatArrayOf(3.dp.toPx(), 3.dp.toPx())),
        )
        drawCircle(accent, radius = 5.dp.toPx(), center = chosen)
    }
}

private val CHART_LEFT = 36.dp
private val CHART_TOP = 8.dp
private val CHART_RIGHT = 4.dp
private val CHART_BOTTOM = 20.dp

private fun monotonePath(points: List<Offset>): Path {
    val path = Path()
    path.moveTo(points.first().x, points.first().y)
    val count = points.size
    val widths = FloatArray(count - 1) { points[it + 1].x - points[it].x }
    val slopes = FloatArray(count - 1) { (points[it + 1].y - points[it].y) / widths[it] }
    val tangents =
        FloatArray(count) { index ->
            when (index) {
                0 -> slopes[0]
                count - 1 -> slopes[count - 2]
                else ->
                    if (slopes[index - 1] * slopes[index] <= 0f) 0f
                    else (slopes[index - 1] + slopes[index]) / 2
            }
        }
    for (index in 0 until count - 1) {
        val slope = slopes[index]
        if (slope == 0f) {
            tangents[index] = 0f
            tangents[index + 1] = 0f
            continue
        }
        val a = tangents[index] / slope
        val b = tangents[index + 1] / slope
        val length = a * a + b * b
        if (length > 9f) {
            val scale = 3f / sqrt(length)
            tangents[index] = scale * a * slope
            tangents[index + 1] = scale * b * slope
        }
    }
    for (index in 0 until count - 1) {
        val from = points[index]
        val to = points[index + 1]
        val third = widths[index] / 3
        path.cubicTo(
            from.x + third,
            from.y + tangents[index] * third,
            to.x - third,
            to.y - tangents[index + 1] * third,
            to.x,
            to.y,
        )
    }
    return path
}
