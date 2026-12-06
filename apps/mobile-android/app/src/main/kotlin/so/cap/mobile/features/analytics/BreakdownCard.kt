package so.cap.mobile.features.analytics

import androidx.annotation.StringRes
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.SegmentedButton
import androidx.compose.material3.SegmentedButtonDefaults
import androidx.compose.material3.SingleChoiceSegmentedButtonRow
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import java.text.NumberFormat
import java.util.Locale
import so.cap.kit.AnalyticsBreakdown
import so.cap.kit.CapFormat
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.capCardBackground
import so.cap.mobile.designsystem.monospacedDigit

internal class BreakdownTab(
    @StringRes val title: Int,
    val rows: List<AnalyticsBreakdown>,
    val isCountry: Boolean = false,
)

internal fun breakdownLabel(
    row: AnalyticsBreakdown,
    isCountry: Boolean,
    unknown: String,
    locale: Locale = Locale.getDefault(),
): String {
    if (isCountry) return CapFormat.regionName(row.name, locale)
    val subtitle = row.subtitle
    if (subtitle != null && subtitle.length == 2) {
        return "${row.name}, ${CapFormat.regionName(subtitle, locale)}"
    }
    return row.name.ifEmpty { unknown }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun BreakdownCard(
    @StringRes title: Int,
    tabs: List<BreakdownTab>,
    modifier: Modifier = Modifier,
) {
    var selected by rememberSaveable { mutableIntStateOf(0) }
    Column(
        modifier = modifier.fillMaxWidth().capCardBackground().padding(16.dp),
        verticalArrangement = Arrangement.spacedBy(14.dp),
    ) {
        Text(stringResource(title), style = CapType.headline)
        SingleChoiceSegmentedButtonRow(Modifier.fillMaxWidth()) {
            tabs.forEachIndexed { index, tab ->
                SegmentedButton(
                    selected = index == selected,
                    onClick = { selected = index },
                    shape = SegmentedButtonDefaults.itemShape(index, tabs.size),
                    icon = {},
                    label = { Text(stringResource(tab.title)) },
                )
            }
        }
        val tab = tabs[selected.coerceAtMost(tabs.lastIndex)]
        if (tab.rows.isEmpty()) {
            Text(
                text = stringResource(R.string.analytics_no_data),
                modifier = Modifier.padding(vertical = 8.dp),
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                style = CapType.subheadline,
            )
        } else {
            val largest = tab.rows.maxOf { it.views }
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                tab.rows.take(8).forEach { BreakdownRow(it, tab.isCountry, largest) }
            }
        }
    }
}

@Composable
private fun BreakdownRow(row: AnalyticsBreakdown, isCountry: Boolean, largest: Int) {
    val bar = MaterialTheme.colorScheme.primary.copy(alpha = 0.12f)
    val flag = if (isCountry) CapFormat.flag(row.name) else row.subtitle?.let(CapFormat::flag)
    Row(
        modifier =
            Modifier.fillMaxWidth()
                .drawBehind {
                    val width =
                        maxOf(8.dp.toPx(), size.width * row.views / largest.coerceAtLeast(1))
                    drawRoundRect(
                        color = bar,
                        size = Size(width.coerceAtMost(size.width), size.height),
                        cornerRadius = CornerRadius(8.dp.toPx()),
                    )
                }
                .padding(horizontal = 10.dp, vertical = 8.dp)
                .semantics(mergeDescendants = true) {},
        horizontalArrangement = Arrangement.spacedBy(10.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        if (flag != null) Text(flag, style = CapType.subheadline)
        Text(
            text = breakdownLabel(row, isCountry, stringResource(R.string.analytics_unknown)),
            modifier = Modifier.weight(1f),
            style = CapType.subheadline,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
        Text(
            text = NumberFormat.getIntegerInstance().format(row.views),
            style = CapType.subheadline.copy(fontWeight = FontWeight.SemiBold).monospacedDigit(),
        )
        Text(
            text = CapFormat.percentage(row.percentage),
            modifier = Modifier.width(44.dp),
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            textAlign = TextAlign.End,
            style = CapType.caption.monospacedDigit(),
        )
    }
}
