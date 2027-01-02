package so.cap.mobile.features.analytics

import androidx.annotation.StringRes
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import java.util.Locale
import so.cap.kit.AnalyticsBreakdown
import so.cap.kit.AnalyticsMetric
import so.cap.kit.CapFormat
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.monospacedDigit

internal class AudienceTab(
    @StringRes val title: Int,
    val rows: List<AnalyticsBreakdown>,
    val isCountry: Boolean = false,
)

// The server counts the views and each list on their own. A part larger than the whole means the
// two weren't counted from the same visits, and then no part of that list has a share.
internal fun wholeOf(rows: List<AnalyticsBreakdown>, total: Int): Int? = total.takeIf { whole ->
    whole > 0 && rows.all { it.views <= whole }
}

internal fun audienceName(
    row: AnalyticsBreakdown,
    isCountry: Boolean,
    unknown: String,
    locale: Locale = Locale.getDefault(),
): String {
    if (row.name.isBlank() || row.name.equals("unknown", ignoreCase = true)) return unknown
    if (isCountry) return CapFormat.regionName(row.name, locale)
    val subtitle = row.subtitle
    if (subtitle != null && subtitle.length == 2) {
        return "${row.name}, ${CapFormat.regionName(subtitle, locale)}"
    }
    return row.name
}

@Composable
internal fun SectionTitle(
    @StringRes title: Int,
    modifier: Modifier = Modifier,
    note: String? = null,
) {
    FlowRow(modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween) {
        Text(
            stringResource(title),
            modifier = Modifier.alignByBaseline().semantics { heading() },
            color = CapTheme.colors.onCanvas,
            style = CapType.panelHeading,
        )
        if (note != null) {
            Text(
                note,
                modifier = Modifier.alignByBaseline(),
                color = CapTheme.colors.onCanvasSecondary,
                style = CapType.secondary,
            )
        }
    }
}

@Composable
internal fun ShowMore(total: Int, isOpen: Boolean, onChange: (Boolean) -> Unit) {
    Box(
        Modifier.fillMaxWidth().heightIn(min = 52.dp).clickable(role = Role.Button) {
            onChange(!isOpen)
        },
        contentAlignment = Alignment.CenterStart,
    ) {
        Text(
            if (isOpen) stringResource(R.string.analytics_show_less)
            else stringResource(R.string.analytics_show_all, total),
            color = CapTheme.colors.link,
            style = CapType.control,
        )
    }
}

private const val ROWS_AT_FIRST = 5

@Composable
internal fun Audience(
    @StringRes title: Int,
    tabs: List<AudienceTab>,
    total: Int,
    format: TrendFormat,
    modifier: Modifier = Modifier,
    note: String? = null,
) {
    val filled = tabs.filter { it.rows.isNotEmpty() }
    if (filled.isEmpty()) return
    var chosen by rememberSaveable { mutableIntStateOf(tabs.first().title) }
    var isOpen by rememberSaveable { mutableStateOf(false) }
    val tab = filled.firstOrNull { it.title == chosen } ?: filled.first()
    Column(modifier.fillMaxWidth()) {
        SectionTitle(title, note = note)
        WordTabs(
            filled.map { it.title },
            tab.title,
            onSelect = {
                chosen = it
                isOpen = false
            },
            label = { stringResource(it) },
        )
        val rows = if (isOpen) tab.rows else tab.rows.take(ROWS_AT_FIRST)
        val whole = wholeOf(tab.rows, total)
        val most = tab.rows.maxOf { it.views }
        rows.forEach { row -> AudienceRow(row, tab.isCountry, whole, most, format) }
        if (tab.rows.size > ROWS_AT_FIRST) ShowMore(tab.rows.size, isOpen) { isOpen = it }
    }
}

@Composable
private fun AudienceRow(
    row: AnalyticsBreakdown,
    isCountry: Boolean,
    total: Int?,
    most: Int,
    format: TrendFormat,
) {
    val colors = CapTheme.colors
    val name = audienceName(row, isCountry, stringResource(R.string.analytics_unknown))
    val views = format.counted(AnalyticsMetric.VIEWS, row.views)
    val share = total?.let { format.share(row.views, it) }
    val reach =
        animateFloatAsState(
            (row.views / (total ?: most).coerceAtLeast(1).toFloat()).coerceIn(0f, 1f),
            CapMotion.smooth(),
            label = "reach",
        )
    Row(
        Modifier.fillMaxWidth()
            .heightIn(min = 52.dp)
            .drawBehind {
                val thin = 1.dp.toPx()
                val thick = 2.5.dp.toPx()
                val y = size.height - thick
                drawRect(
                    colors.hairline,
                    Offset(0f, y + (thick - thin) / 2),
                    Size(size.width, thin),
                )
                drawRoundRect(
                    colors.action,
                    Offset(0f, y),
                    Size(maxOf(thick, size.width * reach.value), thick),
                    CornerRadius(thick / 2),
                )
            }
            .padding(top = 10.dp, bottom = 12.dp)
            .clearAndSetSemantics {
                contentDescription = listOfNotNull(name, views, share).joinToString()
            },
        horizontalArrangement = Arrangement.spacedBy(12.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(
            name,
            modifier = Modifier.weight(1f),
            color = colors.onCanvas,
            style = CapType.bodyText,
            maxLines = 2,
            overflow = TextOverflow.Ellipsis,
        )
        Text(
            format.number(row.views),
            color = colors.onCanvasSecondary,
            style = CapType.secondary.monospacedDigit(),
        )
        if (share != null) {
            Text(
                share,
                modifier = Modifier.widthIn(min = 44.dp),
                color = colors.onCanvas,
                style = CapType.control.monospacedDigit(),
                textAlign = TextAlign.End,
            )
        }
    }
}
