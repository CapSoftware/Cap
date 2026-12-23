package so.cap.mobile.features.analytics

import androidx.annotation.StringRes
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import java.text.NumberFormat
import java.util.Locale
import so.cap.kit.AnalyticsBreakdown
import so.cap.kit.CapFormat
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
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

@Composable
internal fun BreakdownCard(
    @StringRes title: Int,
    tabs: List<BreakdownTab>,
    modifier: Modifier = Modifier,
) {
    var index by rememberSaveable { mutableIntStateOf(0) }
    var expanded by remember { mutableStateOf(false) }
    var showAll by rememberSaveable(index) { mutableStateOf(false) }
    val tab = tabs[index.coerceAtMost(tabs.lastIndex)]
    val colors = CapTheme.colors
    Column(modifier = modifier.fillMaxWidth()) {
        Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
            Text(
                stringResource(title),
                style = CapType.panelHeading,
                modifier = Modifier.weight(1f).semantics { heading() },
            )
            Box {
                TextButton(
                    onClick = { expanded = true },
                    modifier = Modifier.widthIn(max = 160.dp),
                ) {
                    Text(
                        stringResource(tab.title),
                        modifier = Modifier.weight(1f, fill = false),
                        color = colors.link,
                        style = CapType.secondary,
                    )
                    Icon(
                        painterResource(CapIcons.ChevronDown),
                        null,
                        tint = colors.link,
                        modifier = Modifier.size(18.dp),
                    )
                }
                DropdownMenu(expanded, onDismissRequest = { expanded = false }) {
                    tabs.forEachIndexed { i, option ->
                        DropdownMenuItem(
                            text = { Text(stringResource(option.title), style = CapType.bodyText) },
                            modifier = Modifier.semantics { selected = index == i },
                            onClick = {
                                index = i
                                expanded = false
                            },
                            trailingIcon =
                                if (index == i) {
                                    { Icon(painterResource(CapIcons.Check), null) }
                                } else null,
                        )
                    }
                }
            }
        }
        if (tab.rows.isEmpty()) {
            Text(
                stringResource(R.string.analytics_no_data),
                modifier = Modifier.padding(vertical = 12.dp),
                color = colors.onCanvasSecondary,
                style = CapType.bodyText,
            )
        } else {
            val largest = tab.rows.maxOf { it.views }.coerceAtLeast(1)
            val visible = if (showAll) tab.rows else tab.rows.take(3)
            visible.forEach { BreakdownRow(it, tab.isCountry, largest) }
            if (tab.rows.size > 3) {
                TextButton(onClick = { showAll = !showAll }, modifier = Modifier.fillMaxWidth()) {
                    Text(
                        stringResource(
                            if (showAll) R.string.viewer_show_less else R.string.viewer_view_all
                        ),
                        style = CapType.control,
                        color = colors.link,
                    )
                }
            }
        }
    }
}

@Composable
private fun BreakdownRow(row: AnalyticsBreakdown, isCountry: Boolean, largest: Int) {
    val colors = CapTheme.colors
    val fraction = (row.views.toFloat() / largest).coerceIn(0f, 1f)
    Row(
        modifier =
            Modifier.fillMaxWidth().heightIn(min = 56.dp).padding(vertical = 6.dp).semantics(
                mergeDescendants = true
            ) {},
        horizontalArrangement = Arrangement.spacedBy(12.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(
            breakdownLabel(row, isCountry, stringResource(R.string.analytics_unknown)),
            modifier = Modifier.weight(2f),
            style = CapType.bodyText,
        )
        Box(
            Modifier.weight(1f)
                .height(6.dp)
                .background(colors.link.copy(alpha = 0.12f), CircleShape)
        ) {
            Box(Modifier.fillMaxWidth(fraction).height(6.dp).background(colors.action, CircleShape))
        }
        Column(horizontalAlignment = Alignment.End) {
            Text(
                NumberFormat.getIntegerInstance().format(row.views),
                style = CapType.bodyText.monospacedDigit(),
                color = colors.onCanvas,
            )
            Text(
                CapFormat.percentage(row.percentage),
                style = CapType.secondary.monospacedDigit(),
                color = colors.onCanvasSecondary,
            )
        }
    }
}
