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
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.Icon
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
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.PathEffect
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.ProgressBarRangeInfo
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.progressBarRangeInfo
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.setProgress
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.style.TextAlign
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
import kotlin.math.roundToInt
import so.cap.kit.AnalyticsCounts
import so.cap.kit.AnalyticsPoint
import so.cap.kit.AnalyticsRange
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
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
    counts: AnalyticsCounts? = null,
) {
    var metric by rememberSaveable { mutableStateOf(TrendMetric.Views) }
    val trend = remember(points, metric) { trendPoints(points, metric) }
    var selectedIndex by remember(trend, metric, range) { mutableStateOf<Int?>(null) }
    val active = selectedIndex?.let(trend::getOrNull)
    val total =
        when (metric) {
            TrendMetric.Views -> counts?.views
            TrendMetric.Comments -> counts?.comments
            TrendMetric.Reactions -> counts?.reactions
        }
    val haptics = LocalHapticFeedback.current
    val title = stringResource(metric.title)
    val format = remember(range) { bucketFormatter(range, "jm") }
    val pointLabel = active?.let {
        stringResource(
            R.string.analytics_point,
            NumberFormat.getIntegerInstance().format(it.value),
            format.format(it.date),
        )
    }
    val colors = CapTheme.colors
    Column(modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(14.dp)) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            val value = active?.value ?: total
            if (value != null) MetricTile(title, value, Modifier.weight(1f))
            else Text(title, modifier = Modifier.weight(1f), style = CapType.panelHeading)
            MetricPicker(metric, onSelect = { metric = it })
        }
        if (trend.isEmpty()) {
            Box(Modifier.fillMaxWidth().heightIn(min = 160.dp), Alignment.Center) {
                Text(
                    stringResource(R.string.analytics_no_activity),
                    color = colors.onCanvasSecondary,
                    style = CapType.bodyText,
                )
            }
        } else {
            val label = stringResource(R.string.analytics_chart_label, title)
            val pointState = pointLabel ?: stringResource(R.string.analytics_over_time)
            TrendChart(
                trend,
                selectedIndex,
                onSelect = { index ->
                    if (index != selectedIndex) {
                        selectedIndex = index
                        if (index != null)
                            haptics.performHapticFeedback(HapticFeedbackType.SegmentTick)
                    }
                },
                modifier =
                    Modifier.align(Alignment.CenterHorizontally)
                        .widthIn(max = 440.dp)
                        .fillMaxWidth()
                        .height(146.dp)
                        .semantics {
                            contentDescription = label
                            stateDescription = pointState
                            if (trend.size > 1) {
                                progressBarRangeInfo =
                                    ProgressBarRangeInfo(
                                        (selectedIndex ?: 0).toFloat(),
                                        0f..trend.lastIndex.toFloat(),
                                        steps = trend.size - 2,
                                    )
                                setProgress { target ->
                                    if (!target.isFinite()) return@setProgress false
                                    selectedIndex = target.roundToInt().coerceIn(trend.indices)
                                    true
                                }
                            }
                        },
            )
            Row(
                Modifier.align(Alignment.CenterHorizontally).widthIn(max = 440.dp).fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
            ) {
                val indices = labelIndices(trend.size)
                val endpoints = listOf(indices.first(), indices.last()).distinct()
                endpoints.forEach { index ->
                    Text(
                        format.format(trend[index].date),
                        style = CapType.secondary.monospacedDigit(),
                        color = colors.onCanvasSecondary,
                    )
                }
            }
            if (pointLabel != null) {
                TextButton(modifier = Modifier.fillMaxWidth(), onClick = { selectedIndex = null }) {
                    Text(
                        pointLabel,
                        style = CapType.control,
                        color = colors.link,
                        textAlign = TextAlign.Center,
                    )
                }
            }
        }
    }
}

@Composable
private fun MetricPicker(metric: TrendMetric, onSelect: (TrendMetric) -> Unit) {
    var expanded by remember { mutableStateOf(false) }
    Box {
        TextButton(onClick = { expanded = true }) {
            Text(
                stringResource(metric.title),
                style = CapType.control,
                color = CapTheme.colors.link,
            )
            Spacer(Modifier.width(4.dp))
            Icon(
                painterResource(CapIcons.ChevronDown),
                contentDescription = null,
                modifier = Modifier.size(16.dp),
            )
        }
        DropdownMenu(expanded = expanded, onDismissRequest = { expanded = false }) {
            TrendMetric.entries.forEach { option ->
                DropdownMenuItem(
                    text = { Text(stringResource(option.title)) },
                    modifier = Modifier.semantics { selected = option == metric },
                    onClick = {
                        expanded = false
                        onSelect(option)
                    },
                    leadingIcon = {
                        if (option == metric) {
                            Icon(painterResource(CapIcons.Check), contentDescription = null)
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
    selected: Int?,
    onSelect: (Int?) -> Unit,
    modifier: Modifier = Modifier,
) {
    val colors = CapTheme.colors
    val select by rememberUpdatedState(onSelect)
    val chosen by rememberUpdatedState(selected)
    val top = remember(points) { TrendAxis.of(points.maxOf { it.value }).top.coerceAtLeast(1) }
    val positions =
        remember(points) {
            val first = points.first().date.toEpochMilli()
            val span = points.last().date.toEpochMilli() - first
            val inset = 0.5f / points.size
            points.map { point ->
                if (span == 0L) 0.5f
                else inset + (1 - 2 * inset) * (point.date.toEpochMilli() - first) / span
            }
        }
    val width =
        remember(positions) {
            positions.zipWithNext { a, b -> b - a }.minOrNull() ?: 1f
        }
    Canvas(
        modifier.pointerInput(points) {
            awaitEachGesture {
                val down = awaitFirstDown()
                fun index(x: Float) = nearestIndex(positions, x / size.width.coerceAtLeast(1))
                val drag =
                    awaitHorizontalTouchSlopOrCancellation(down.id) { change, _ ->
                        select(index(change.position.x))
                        change.consume()
                    }
                if (drag != null) {
                    horizontalDrag(drag.id) { change ->
                        select(index(change.position.x))
                        change.consume()
                    }
                } else if (
                    currentEvent.changes.any { it.id == down.id && !it.pressed && !it.isConsumed }
                ) {
                    select(index(down.position.x).takeUnless { it == chosen })
                }
            }
        }
    ) {
        val accent = colors.action
        val barWidth = (size.width * width * 0.72f).coerceIn(1f, 28.dp.toPx())
        for (line in 0..3) {
            val y = size.height * line / 3
            drawLine(colors.hairline, Offset(0f, y), Offset(size.width, y), 1.dp.toPx())
        }
        points.forEachIndexed { index, point ->
            val h = size.height * point.value / top
            if (h <= 0) return@forEachIndexed
            val x = size.width * positions[index]
            val radius = minOf(barWidth / 4, h / 2, 4.dp.toPx())
            drawRoundRect(
                color =
                    if (selected == null || selected == index) accent
                    else accent.copy(alpha = 0.36f),
                topLeft = Offset(x - barWidth / 2, size.height - h),
                size = Size(barWidth, h),
                cornerRadius = CornerRadius(radius),
            )
        }
        selected?.let {
            val x = positions[it] * size.width
            drawLine(
                colors.link,
                Offset(x, 0f),
                Offset(x, size.height),
                1.dp.toPx(),
                pathEffect = PathEffect.dashPathEffect(floatArrayOf(3.dp.toPx(), 3.dp.toPx())),
            )
        }
    }
}
