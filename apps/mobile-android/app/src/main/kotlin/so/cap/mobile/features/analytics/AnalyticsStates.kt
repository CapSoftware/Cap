package so.cap.mobile.features.analytics

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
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
import so.cap.mobile.designsystem.monospacedDigit
import so.cap.mobile.features.home.copyLink
import so.cap.mobile.features.home.shareCap

private val ReadingWidth = 520.dp

@Composable
private fun Message(title: String, body: String, modifier: Modifier = Modifier) {
    Column(modifier.widthIn(max = ReadingWidth), verticalArrangement = Arrangement.spacedBy(6.dp)) {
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
    Column(Modifier.padding(top = 12.dp), verticalArrangement = Arrangement.spacedBy(16.dp)) {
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
    val scope = model.scope
    val wasWatched =
        if (scope is AnalyticsScope.Cap) (session.knownCap(scope.id.rawValue)?.viewCount ?: 0) > 0
        else session.recentCaps.any { it.viewCount > 0 }
    val title =
        stringResource(
            if (wasWatched) R.string.analytics_empty_recent else R.string.analytics_empty_title
        )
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
    val context = LocalContext.current
    CapRows(recent.map { it.watched(null) }, null, format, onOpenCap) { shareCap(context, it) }
}

private fun CapSummary.watched(views: Int?) =
    WatchedCap(id, title, views, this, isInAll = views != null)

@Composable
internal fun NeedsPro(model: AnalyticsModel) {
    Message(
        stringResource(R.string.analytics_pro_title),
        stringResource(
            if (model.scope == AnalyticsScope.Organization) R.string.analytics_pro_message
            else R.string.analytics_pro_cap_message
        ),
        Modifier.padding(top = 12.dp),
    )
    Text(
        stringResource(R.string.analytics_pro_where),
        modifier = Modifier.padding(top = 12.dp).widthIn(max = ReadingWidth),
        color = CapTheme.colors.onCanvas,
        style = CapType.bodyText,
    )
}

// Without a chart, the counts the library already holds are still worth showing.
@Composable
internal fun KnownCount(model: AnalyticsModel, session: SessionModel, format: TrendFormat) {
    val scope = model.scope as? AnalyticsScope.Cap ?: return
    val views = session.knownCap(scope.id.rawValue)?.viewCount ?: return
    Column(Modifier.semantics(mergeDescendants = true) {}.padding(top = 12.dp, bottom = 20.dp)) {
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

@Composable
internal fun KnownCaps(
    model: AnalyticsModel,
    session: SessionModel,
    format: TrendFormat,
    onOpenCap: (String) -> Unit,
) {
    if (model.scope != AnalyticsScope.Organization) return
    val counted = session.recentCaps.filter { it.viewCount > 0 }.sortedByDescending { it.viewCount }
    if (counted.isEmpty()) return
    WatchedCaps(
        R.string.analytics_pro_recent,
        counted.map { it.watched(it.viewCount) },
        total = null,
        format,
        onOpenCap,
        Modifier.padding(top = 40.dp),
    )
}
