package so.cap.mobile.features.analytics

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.TextUnit
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import so.cap.kit.AnalyticsMetric
import so.cap.kit.AnalyticsRange
import so.cap.kit.CapApiError
import so.cap.kit.CapSummary
import so.cap.kit.Trend
import so.cap.mobile.R
import so.cap.mobile.app.SessionModel
import so.cap.mobile.designsystem.CapButton
import so.cap.mobile.designsystem.CapButtonSize
import so.cap.mobile.designsystem.CapButtonStyle
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.LocalCapEnvironment
import so.cap.mobile.designsystem.SkeletonBlock
import so.cap.mobile.designsystem.monospacedDigit
import so.cap.mobile.designsystem.shimmering
import so.cap.mobile.features.home.copyLink

@Composable
private fun Message(title: String, body: String, modifier: Modifier = Modifier) {
    Column(modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(6.dp)) {
        Text(
            title,
            modifier = Modifier.semantics { heading() },
            color = CapTheme.colors.onCanvas,
            style = CapType.panelHeading,
        )
        Text(body, color = CapTheme.colors.onCanvasSecondary, style = CapType.bodyText)
    }
}

@Composable
internal fun Failure(error: CapApiError, onRetry: () -> Unit) {
    Column(Modifier.padding(top = 24.dp), verticalArrangement = Arrangement.spacedBy(20.dp)) {
        Message(stringResource(R.string.analytics_failed_title), error.description)
        CapButton(
            stringResource(R.string.analytics_try_again),
            onRetry,
            style = CapButtonStyle.Quiet,
            size = CapButtonSize.Medium,
        )
    }
}

private fun lastWatched(model: AnalyticsModel) =
    AnalyticsRange.entries
        .mapNotNull { range ->
            model.loaded(range)?.let { Trend.of(it, range, AnalyticsMetric.VIEWS).lastActive }
        }
        .maxByOrNull { it.at }

private const val CAPS_TO_SHARE = 3

@Composable
internal fun NothingWatched(
    model: AnalyticsModel,
    session: SessionModel,
    format: TrendFormat,
    onOpenCap: (String) -> Unit,
) {
    val last = lastWatched(model)
    val title = stringResource(R.string.analytics_empty_title)
    val scope = model.scope
    if (scope is AnalyticsScope.Cap) {
        val context = LocalContext.current
        val environment = LocalCapEnvironment.current
        Message(
            last?.let { stringResource(R.string.analytics_empty_last, format.day(it)) } ?: title,
            stringResource(R.string.analytics_empty_cap),
        )
        Spacer(Modifier.height(20.dp))
        CapButton(
            stringResource(R.string.analytics_copy_link),
            onClick = {
                val url =
                    session.knownCap(scope.id.rawValue)?.shareUrl ?: environment.shareUrl(scope.id)
                copyLink(context, url, session.toasts)
            },
            size = CapButtonSize.Medium,
        )
        return
    }
    val recent = session.recentCaps.filter { !it.isProcessing }.take(CAPS_TO_SHARE)
    if (recent.isEmpty()) {
        Message(title, stringResource(R.string.analytics_empty_new))
        return
    }
    Message(
        last?.let { stringResource(R.string.analytics_empty_last, format.day(it)) } ?: title,
        stringResource(R.string.analytics_empty_share),
    )
    Spacer(Modifier.height(20.dp))
    recent.forEach { cap -> WatchedRow(cap.watched(null), null, format) { onOpenCap(cap.id) } }
}

private fun CapSummary.watched(views: Int?) = WatchedCap(id, title, views, this)

@Composable
internal fun NeedsPro(
    model: AnalyticsModel,
    session: SessionModel,
    format: TrendFormat,
    onOpenCap: (String) -> Unit,
) {
    val scope = model.scope
    if (scope is AnalyticsScope.Cap) {
        val views = session.knownCap(scope.id.rawValue)?.viewCount
        if (views != null) {
            Column(Modifier.semantics(mergeDescendants = true) {}.padding(vertical = 12.dp)) {
                Text(
                    format.number(views),
                    color = CapTheme.colors.onCanvas,
                    style =
                        CapType.libraryTitle
                            .monospacedDigit()
                            .copy(fontSize = HeadlineSize, lineHeight = HeadlineSize * 1.08f),
                )
                Text(
                    pluralStringResource(R.plurals.analytics_pro_views, views),
                    color = CapTheme.colors.onCanvas,
                    style = CapType.reading,
                )
            }
        }
        Message(
            stringResource(R.string.analytics_pro_title),
            stringResource(R.string.analytics_pro_cap_message),
            Modifier.padding(top = 20.dp),
        )
        return
    }
    Message(
        stringResource(R.string.analytics_pro_title),
        stringResource(R.string.analytics_pro_message),
        Modifier.padding(top = 12.dp),
    )
    val counted =
        session.recentCaps.filter { it.viewCount > 0 }.sortedByDescending { it.viewCount }
    if (counted.isNotEmpty()) {
        Spacer(Modifier.height(36.dp))
        WatchedCaps(
            R.string.analytics_pro_recent,
            counted.map { it.watched(it.viewCount) },
            total = null,
            format,
            onOpenCap,
        )
    }
}

@Composable
internal fun LeadPlaceholder(size: TextUnit) {
    val loading = stringResource(R.string.analytics_loading)
    val density = LocalDensity.current
    val (number, caption, detail) =
        with(density) { Triple((size * 1.08f).toDp(), 25.sp.toDp(), 23.sp.toDp()) }
    Column(Modifier.padding(top = 12.dp).semantics { contentDescription = loading }.shimmering()) {
        Box(Modifier.height(number), contentAlignment = Alignment.CenterStart) {
            SkeletonBlock(Modifier.size(150.dp, number * 0.66f))
        }
        Box(Modifier.height(caption), contentAlignment = Alignment.CenterStart) {
            SkeletonBlock(Modifier.size(180.dp, 14.dp))
        }
        Box(Modifier.height(detail), contentAlignment = Alignment.CenterStart) {
            SkeletonBlock(Modifier.size(210.dp, 13.dp))
        }
    }
}

@Composable
internal fun ChartPlaceholder(modifier: Modifier) {
    val colors = CapTheme.colors
    Canvas(modifier.fillMaxWidth().padding(top = 6.dp)) {
        val top = 26.dp.toPx()
        val bottom = size.height - 42.dp.toPx()
        val right = size.width - 34.dp.toPx()
        for (y in listOf(top, (top + bottom) / 2, bottom)) {
            drawLine(colors.hairline, Offset(0f, y), Offset(right, y), 1.dp.toPx())
        }
    }
}

@Composable
internal fun DetailsPlaceholder() {
    Column(Modifier.shimmering(), verticalArrangement = Arrangement.spacedBy(13.dp)) {
        SkeletonBlock(Modifier.size(150.dp, 22.dp))
        repeat(3) {
            Row(Modifier.height(63.dp), verticalAlignment = Alignment.CenterVertically) {
                SkeletonBlock(Modifier.width(112.dp).fillMaxHeight())
                Spacer(Modifier.width(14.dp))
                Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    SkeletonBlock(Modifier.size(170.dp, 14.dp))
                    SkeletonBlock(Modifier.size(80.dp, 12.dp))
                }
            }
        }
    }
}
