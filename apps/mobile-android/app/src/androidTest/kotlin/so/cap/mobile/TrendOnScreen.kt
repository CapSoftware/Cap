package so.cap.mobile

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.junit4.ComposeContentTestRule
import androidx.compose.ui.unit.dp
import java.time.Instant
import java.time.temporal.ChronoUnit
import so.cap.kit.AnalyticsBreakdowns
import so.cap.kit.AnalyticsCounts
import so.cap.kit.AnalyticsData
import so.cap.kit.AnalyticsMetric
import so.cap.kit.AnalyticsPoint
import so.cap.kit.AnalyticsRange
import so.cap.kit.AnalyticsSnapshot
import so.cap.kit.TrendAxis
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.features.analytics.HandCue
import so.cap.mobile.features.analytics.Headline
import so.cap.mobile.features.analytics.HeadlineText
import so.cap.mobile.features.analytics.TrendChart
import so.cap.mobile.features.analytics.TrendChartState
import so.cap.mobile.features.analytics.TrendScene
import so.cap.mobile.features.analytics.rememberTrendChartState
import so.cap.mobile.features.analytics.rememberTrendFormat

internal fun dailyViews(vararg views: Int): TrendScene {
    val start = Instant.parse("2026-11-01T00:00:00Z")
    val points = views.mapIndexed { day, count ->
        AnalyticsPoint(start.plus(day.toLong(), ChronoUnit.DAYS).toString(), views = count)
    }
    val data =
        AnalyticsData(
            capName = null,
            AnalyticsCounts(views = views.sum()),
            points,
            AnalyticsBreakdowns(),
        )
    return TrendScene(
        AnalyticsRange.MONTH,
        AnalyticsMetric.VIEWS,
        AnalyticsSnapshot(data, start.plus(views.size.toLong(), ChronoUnit.DAYS)),
    )
}

internal class TrendOnScreen(private val compose: ComposeContentTestRule, first: TrendScene) {
    lateinit var state: TrendChartState
        private set

    var scene by mutableStateOf(first)
    var scales by mutableStateOf<List<TrendAxis>?>(null)
    val cues = mutableListOf<HandCue>()
    val zooms = mutableListOf<Int>()

    val chart
        get() = compose.onNode(hasContentDescription("Views over time"))

    fun show() {
        compose.setContent {
            CapTheme(darkTheme = false) {
                state = rememberTrendChartState()
                val format = rememberTrendFormat()
                Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState())) {
                    Spacer(Modifier.height(400.dp))
                    Headline(
                        remember(scene) { HeadlineText("days", "") },
                        scene,
                        state,
                        format,
                    )
                    TrendChart(
                        scene,
                        state,
                        format,
                        label = "Views over time",
                        summary = "The month so far",
                        onCue = { cues += it },
                        onZoom = {
                            zooms += it
                            true
                        },
                        modifier = Modifier.fillMaxWidth().height(256.dp),
                        scales = scales ?: listOf(scene.axis),
                    )
                    Spacer(Modifier.height(1200.dp))
                }
            }
        }
        compose.waitForIdle()
    }

    fun x(index: Int, width: Int): Float =
        with(compose.density) {
            val frame = checkNotNull(state.frame)
            val inset = 7.dp.toPx()
            inset + (width - inset * 2 - frame.gutter) * scene.positions[index]
        }
}
