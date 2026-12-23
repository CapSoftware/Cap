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
import so.cap.kit.AnalyticsMetric
import so.cap.kit.AnalyticsSnapshot
import so.cap.kit.TrendComparison
import so.cap.mobile.R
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
    shown: AnalyticsModel.Shown,
    wider: AnalyticsSnapshot?,
    isComparing: Boolean,
    metric: AnalyticsMetric,
    format: TrendFormat,
    isPending: Boolean,
    onZoom: (Int) -> Boolean,
    modifier: Modifier,
    size: TextUnit = HeadlineSize,
) {
    val haptics = rememberCapHaptics()
    val state = rememberTrendChartState()
    val scene = remember(shown, metric) { TrendScene(shown.range, metric, shown.snapshot) }
    val text =
        remember(scene, wider, isComparing, format) {
            val count = metric.total(shown.snapshot.data.counts)
            val comparison = TrendComparison.of(shown.range, metric, shown.snapshot, wider)
            HeadlineText(
                count,
                format.caption(metric, count, format.period(shown.range, scene.trend)),
                when {
                    comparison != null -> format.comparison(comparison)
                    isComparing -> ""
                    else -> format.busiest(shown.range, scene.trend).orEmpty()
                },
            )
        }
    Headline(
        text,
        scene,
        state,
        format,
        isPending,
        modifier = Modifier.padding(top = 12.dp),
        size = size,
    )
    TrendChart(
        scene,
        state,
        format,
        label = stringResource(R.string.analytics_chart_label, stringResource(metric.title)),
        summary = "${format.number(text.count)} ${text.caption}. ${text.detail}".trim(),
        onCue = { cue ->
            when (cue) {
                HandCue.Step -> haptics.tick()
                HandCue.Settle -> haptics.detent()
            }
        },
        onZoom = onZoom,
        modifier = modifier.fillMaxWidth().padding(top = 6.dp),
    )
}
