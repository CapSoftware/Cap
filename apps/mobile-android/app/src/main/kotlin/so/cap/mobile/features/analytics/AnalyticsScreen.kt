package so.cap.mobile.features.analytics

import androidx.annotation.DrawableRes
import androidx.annotation.StringRes
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.IntrinsicSize
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.SegmentedButton
import androidx.compose.material3.SegmentedButtonDefaults
import androidx.compose.material3.SingleChoiceSegmentedButtonRow
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TopAppBar
import androidx.compose.material3.pulltorefresh.PullToRefreshBox
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.launch
import so.cap.kit.AnalyticsData
import so.cap.kit.AnalyticsRange
import so.cap.kit.Space
import so.cap.kit.SpaceKind
import so.cap.mobile.R
import so.cap.mobile.app.SessionModel
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.EmptyState
import so.cap.mobile.designsystem.InkButton
import so.cap.mobile.designsystem.SkeletonBlock
import so.cap.mobile.designsystem.shimmering
import so.cap.mobile.features.analytics.AnalyticsModel.State

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun AnalyticsScreen(model: AnalyticsModel, session: SessionModel, onBack: (() -> Unit)?) {
    val organizationId = session.organizationId
    LaunchedEffect(model, organizationId) { model.organizationChanged(organizationId) }
    LaunchedEffect(model, model.key) { model.load() }
    val isOrganization = model.scope == AnalyticsScope.Organization
    val scope = rememberCoroutineScope()
    var isPulling by remember { mutableStateOf(false) }
    Surface(modifier = Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
        Column {
            TopAppBar(
                title = {
                    Text(
                        stringResource(
                            if (isOrganization) R.string.tab_analytics
                            else R.string.analytics_cap_title
                        )
                    )
                },
                navigationIcon = {
                    if (onBack != null) {
                        IconButton(onClick = onBack) {
                            Icon(
                                painterResource(R.drawable.ic_arrow_back),
                                contentDescription = stringResource(R.string.navigate_back),
                            )
                        }
                    }
                },
                actions = {
                    if (isOrganization && session.spaces.isNotEmpty()) {
                        SpaceFilter(
                            spaces = session.spaces.filter { it.kind == SpaceKind.SPACE },
                            selected = model.spaceId,
                            onSelect = { model.spaceId = it },
                        )
                    }
                },
            )
            PullToRefreshBox(
                isRefreshing = isPulling,
                onRefresh = {
                    scope.launch {
                        isPulling = true
                        try {
                            model.load(force = true)?.join()
                        } finally {
                            isPulling = false
                        }
                    }
                },
                modifier = Modifier.fillMaxSize(),
            ) {
                Column(
                    modifier =
                        Modifier.fillMaxSize()
                            .verticalScroll(rememberScrollState())
                            .padding(horizontal = CapTheme.spacing)
                            .padding(bottom = 24.dp),
                    verticalArrangement = Arrangement.spacedBy(20.dp),
                ) {
                    (model.scope as? AnalyticsScope.Cap)?.let {
                        Text(
                            text = it.title,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                            style = CapType.headline,
                            maxLines = 2,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }
                    RangePicker(model.range, onSelect = { model.range = it })
                    when (val state = model.state) {
                        State.Loading -> AnalyticsSkeleton()
                        State.ProRequired ->
                            EmptyState(
                                icon = R.drawable.ic_monitoring,
                                title = stringResource(R.string.analytics_pro_title),
                                modifier = Modifier.padding(top = 40.dp),
                                description = stringResource(R.string.analytics_pro_message),
                            )
                        is State.Failed ->
                            EmptyState(
                                icon = R.drawable.ic_warning,
                                title = stringResource(R.string.analytics_unavailable),
                                modifier = Modifier.padding(top = 40.dp),
                                description = state.error.description,
                                actions = {
                                    InkButton(onClick = { model.load(force = true) }) {
                                        Text(stringResource(R.string.home_try_again))
                                    }
                                },
                            )
                        is State.Loaded -> {
                            val alpha by animateFloatAsState(if (model.isRefreshing) 0.7f else 1f)
                            AnalyticsContent(
                                data = state.data,
                                range = model.range,
                                showsCaps = isOrganization,
                                modifier = Modifier.alpha(alpha),
                            )
                        }
                    }
                }
            }
        }
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun RangePicker(range: AnalyticsRange, onSelect: (AnalyticsRange) -> Unit) {
    val ranges = AnalyticsRange.entries
    SingleChoiceSegmentedButtonRow(Modifier.fillMaxWidth()) {
        ranges.forEachIndexed { index, option ->
            SegmentedButton(
                selected = option == range,
                onClick = { onSelect(option) },
                shape = SegmentedButtonDefaults.itemShape(index, ranges.size),
                modifier = Modifier.semantics { contentDescription = option.accessibilityTitle },
                icon = {},
                label = { Text(option.title) },
            )
        }
    }
}

@Composable
private fun SpaceFilter(spaces: List<Space>, selected: String?, onSelect: (String?) -> Unit) {
    var expanded by remember { mutableStateOf(false) }
    Box {
        IconButton(onClick = { expanded = true }) {
            Icon(
                painterResource(R.drawable.ic_filter_list),
                contentDescription = stringResource(R.string.analytics_filter),
                tint =
                    if (selected == null) MaterialTheme.colorScheme.onSurface
                    else MaterialTheme.colorScheme.primary,
            )
        }
        DropdownMenu(expanded = expanded, onDismissRequest = { expanded = false }) {
            val options =
                listOf(null to stringResource(R.string.analytics_whole_organization)) +
                    spaces.map { it.id to it.name }
            options.forEach { (id, name) ->
                DropdownMenuItem(
                    text = { Text(name) },
                    onClick = {
                        expanded = false
                        onSelect(id)
                    },
                    modifier = Modifier.semantics { this.selected = id == selected },
                    leadingIcon = {
                        if (id == selected) {
                            Icon(painterResource(R.drawable.ic_check), contentDescription = null)
                        }
                    },
                )
            }
        }
    }
}

@Composable
private fun AnalyticsSkeleton() {
    val label = stringResource(R.string.analytics_loading)
    val card = RoundedCornerShape(CapTheme.cardRadius)
    Column(
        modifier = Modifier.clearAndSetSemantics { contentDescription = label }.shimmering(),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Row(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
            SkeletonBlock(Modifier.weight(1f).height(110.dp), card)
            SkeletonBlock(Modifier.weight(1f).height(110.dp), card)
        }
        SkeletonBlock(Modifier.fillMaxWidth().height(260.dp), card)
        SkeletonBlock(Modifier.fillMaxWidth().height(200.dp), card)
    }
}

@Composable
private fun AnalyticsContent(
    data: AnalyticsData,
    range: AnalyticsRange,
    showsCaps: Boolean,
    modifier: Modifier = Modifier,
) {
    Column(modifier = modifier, verticalArrangement = Arrangement.spacedBy(20.dp)) {
        val colors = CapTheme.colors
        val tiles = buildList {
            add(
                Tile(
                    R.string.analytics_views,
                    data.counts.views,
                    R.drawable.ic_visibility,
                    colors.blue,
                )
            )
            add(
                Tile(
                    R.string.analytics_comments,
                    data.counts.comments,
                    R.drawable.ic_chat_bubble,
                    colors.success,
                )
            )
            add(
                Tile(
                    R.string.analytics_reactions,
                    data.counts.reactions,
                    R.drawable.ic_mood,
                    colors.warning,
                )
            )
            if (showsCaps) {
                add(
                    Tile(
                        R.string.analytics_caps,
                        data.counts.caps,
                        R.drawable.ic_smart_display,
                        colors.purple,
                    )
                )
            }
        }
        Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
            tiles.chunked(if (showsCaps) 2 else 3).forEach { row ->
                Row(
                    modifier = Modifier.height(IntrinsicSize.Max),
                    horizontalArrangement = Arrangement.spacedBy(12.dp),
                ) {
                    row.forEach { tile ->
                        MetricTile(
                            title = stringResource(tile.title),
                            value = tile.value,
                            icon = tile.icon,
                            tint = tile.tint,
                            modifier = Modifier.weight(1f).fillMaxHeight(),
                        )
                    }
                }
            }
        }
        TrendCard(points = data.chart, range = range)
        val breakdowns = data.breakdowns
        BreakdownCard(
            title = R.string.analytics_locations,
            tabs =
                listOf(
                    BreakdownTab(
                        R.string.analytics_countries,
                        breakdowns.countries,
                        isCountry = true,
                    ),
                    BreakdownTab(R.string.analytics_cities, breakdowns.cities),
                ),
        )
        BreakdownCard(
            title = R.string.analytics_technology,
            tabs =
                listOf(
                    BreakdownTab(R.string.analytics_browsers, breakdowns.browsers),
                    BreakdownTab(R.string.analytics_os, breakdowns.operatingSystems),
                    BreakdownTab(R.string.analytics_devices, breakdowns.devices),
                ),
        )
    }
}

private class Tile(
    @StringRes val title: Int,
    val value: Int,
    @DrawableRes val icon: Int,
    val tint: Color,
)
