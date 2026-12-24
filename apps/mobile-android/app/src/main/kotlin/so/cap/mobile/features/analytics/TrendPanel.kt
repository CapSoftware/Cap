package so.cap.mobile.features.analytics

import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.TextUnit
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import java.time.Instant
import so.cap.kit.AnalyticsMetric
import so.cap.kit.AnalyticsRange
import so.cap.kit.TrendComparison
import so.cap.mobile.R
import so.cap.mobile.app.ContentMark
import so.cap.mobile.designsystem.rememberCapHaptics

internal val HeadlineSize = 76.sp

@Composable
internal fun rememberTrendFormat(): TrendFormat {
    val context = LocalContext.current
    val configuration = LocalConfiguration.current
    return remember(context, configuration) { TrendFormat(context) }
}

@Composable
internal fun TrendPanel(
    shown: AnalyticsModel.Shown?,
    range: AnalyticsRange,
    metric: AnalyticsMetric,
    metrics: List<AnalyticsMetric>,
    format: TrendFormat,
    onZoom: (Int) -> Boolean,
    modifier: Modifier,
    size: TextUnit = HeadlineSize,
    isBeside: Boolean = false,
) {
    if (shown != null) ContentMark("analytics")
    val haptics = rememberCapHaptics()
    val state = rememberTrendChartState()
    // Every metric is read against the same width of scale, so the days stay where they are
    // when only the metric changes.
    val scenes =
        remember(shown, range.takeIf { shown == null }, metrics) {
            val now = Instant.now()
            metrics.associateWith {
                if (shown == null) awaitedScene(range, it, now)
                else TrendScene(shown.range, it, shown.snapshot, shown.wider)
            }
        }
    val scales = remember(scenes) { scenes.values.map { it.axis } }
    val scene = scenes.getValue(metric)
    val text =
        remember(scene, format) {
            val comparison = TrendComparison.of(scene.range, scene.trend, scene.window, scene.wider)
            HeadlineText(
                format.caption(metric, scene.total ?: 0, format.period(scene)),
                if (comparison != null) format.comparison(comparison)
                else format.busiest(scene.range, scene.trend).orEmpty(),
                scene.window.sinceThen?.let { format.sinceThen(it, Instant.now()) }.orEmpty(),
            )
        }
    val loading = stringResource(R.string.analytics_loading)
    Headline(
        text,
        scene,
        state,
        format,
        modifier = Modifier.padding(top = if (isBeside) 0.dp else 12.dp),
        size = size,
        isBeside = isBeside,
    )
    TrendChart(
        scene,
        state,
        format,
        label = stringResource(R.string.analytics_chart_label, stringResource(metric.title)),
        summary = if (shown == null) loading else format.sentence(scene, text),
        onCue = { cue ->
            when (cue) {
                HandCue.Step -> haptics.tick()
                HandCue.Settle -> haptics.detent()
            }
        },
        onZoom = onZoom,
        modifier = modifier.fillMaxWidth().padding(top = 6.dp),
        scales = scales,
        isWaiting = shown?.range != range,
    )
}

private fun TrendFormat.period(scene: TrendScene): String =
    if (scene.isAwaited && scene.range == AnalyticsRange.LIFETIME) allTime
    else period(scene.range, scene.trend, scene.isAwaited || scene.window.wholeDays != null)
