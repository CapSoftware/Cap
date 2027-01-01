package so.cap.mobile.features.analytics

import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.pulltorefresh.PullToRefreshBox
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import java.text.NumberFormat
import kotlinx.coroutines.launch
import so.cap.kit.AnalyticsBreakdown
import so.cap.kit.AnalyticsData
import so.cap.kit.AnalyticsRange
import so.cap.kit.Space
import so.cap.kit.SpaceKind
import so.cap.mobile.R
import so.cap.mobile.app.SessionModel
import so.cap.mobile.designsystem.CapHairline
import so.cap.mobile.designsystem.CapIconButton
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapTopBar
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.EmptyState
import so.cap.mobile.designsystem.InkButton
import so.cap.mobile.designsystem.monospacedDigit
import so.cap.mobile.features.analytics.AnalyticsModel.State

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun AnalyticsScreen(
    model: AnalyticsModel,
    session: SessionModel,
    onBack: (() -> Unit)?,
    onOpenCap: (String) -> Unit,
) {
    val organizationId = session.analyticsOrganizationId
    LaunchedEffect(model, organizationId) { model.organizationChanged(organizationId) }
    LaunchedEffect(model, model.key) { model.load() }
    val isOrganization = model.scope == AnalyticsScope.Organization
    val scope = rememberCoroutineScope()
    var isPulling by remember { mutableStateOf(false) }
    val colors = CapTheme.colors
    val title =
        stringResource(if (isOrganization) R.string.tab_analytics else R.string.analytics_cap_title)
    val subject =
        when (val target = model.scope) {
            AnalyticsScope.Organization ->
                session.bootstrap?.organizations?.firstOrNull { it.id == organizationId }?.name
            is AnalyticsScope.Cap -> target.title.ifBlank { stringResource(R.string.cap_untitled) }
        }
    Surface(
        modifier = Modifier.fillMaxSize(),
        color = colors.canvas,
        contentColor = colors.onCanvas,
    ) {
        Column(Modifier.fillMaxSize().safeDrawingPadding()) {
            CapTopBar(
                title = title,
                navigation = {
                    if (onBack != null) {
                        CapIconButton(
                            R.drawable.ic_arrow_back,
                            stringResource(R.string.navigate_back),
                            onClick = onBack,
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
                            .padding(horizontal = CapTheme.compactMargin)
                            .padding(bottom = 24.dp),
                    verticalArrangement = Arrangement.spacedBy(16.dp),
                ) {
                    Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                        if (!subject.isNullOrBlank()) {
                            Text(
                                text = subject,
                                modifier = Modifier.weight(1f).semantics { heading() },
                                style = CapType.panelHeading,
                            )
                        } else Spacer(Modifier.weight(1f))
                        if (isOrganization) {
                            val spaces = session.spaces.filter { it.kind == SpaceKind.SPACE }
                            if (spaces.isNotEmpty()) {
                                SpaceFilter(
                                    spaces,
                                    model.spaceId,
                                    onSelect = { model.spaceId = it },
                                )
                            }
                        }
                    }
                    RangePicker(model.range, onSelect = { model.range = it })
                    when (val state = model.state) {
                        State.Loading ->
                            EmptyState(
                                icon = R.drawable.ic_schedule,
                                title = stringResource(R.string.analytics_loading),
                                modifier = Modifier.padding(top = 40.dp),
                            )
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
                                onOpenCap = onOpenCap,
                                modifier = Modifier.alpha(alpha),
                            )
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun RangePicker(range: AnalyticsRange, onSelect: (AnalyticsRange) -> Unit) {
    val colors = CapTheme.colors
    BoxWithConstraints(
        Modifier.fillMaxWidth()
            .clip(RoundedCornerShape(14.dp))
            .background(colors.panel)
            .padding(4.dp)
    ) {
        val columns =
            if (maxWidth < 56.dp * LocalDensity.current.fontScale * AnalyticsRange.entries.size) 2
            else 4
        Column(Modifier.selectableGroup()) {
            for (row in AnalyticsRange.entries.chunked(columns)) {
                Row(Modifier.fillMaxWidth()) {
                    for (option in row) {
                        val selected = option == range
                        Box(
                            Modifier.weight(1f)
                                .heightIn(min = CapTheme.touchTarget)
                                .clip(RoundedCornerShape(10.dp))
                                .background(if (selected) colors.canvas else Color.Transparent)
                                .selectable(selected, role = Role.RadioButton) { onSelect(option) }
                                .semantics { contentDescription = option.accessibilityTitle }
                                .padding(vertical = 8.dp),
                            contentAlignment = Alignment.Center,
                        ) {
                            Text(
                                option.title,
                                style = if (selected) CapType.control else CapType.bodyText,
                                color = if (selected) colors.link else colors.onCanvasSecondary,
                            )
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun SpaceFilter(spaces: List<Space>, selected: String?, onSelect: (String?) -> Unit) {
    var expanded by remember { mutableStateOf(false) }
    val filter = stringResource(R.string.analytics_filter)
    val spaceName =
        spaces.firstOrNull { it.id == selected }?.name ?: stringResource(R.string.viewer_all_spaces)
    Box {
        TextButton(
            onClick = { expanded = true },
            modifier = Modifier.widthIn(max = 148.dp).semantics { contentDescription = filter },
        ) {
            Text(
                spaceName,
                modifier = Modifier.weight(1f, fill = false),
                style = CapType.secondary,
                color = CapTheme.colors.link,
            )
            Icon(
                painterResource(R.drawable.ic_cap_chevron_down),
                null,
                tint = CapTheme.colors.link,
                modifier = Modifier.size(18.dp),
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
private fun AnalyticsContent(
    data: AnalyticsData,
    range: AnalyticsRange,
    showsCaps: Boolean,
    onOpenCap: (String) -> Unit,
    modifier: Modifier = Modifier,
) {
    Column(modifier = modifier, verticalArrangement = Arrangement.spacedBy(20.dp)) {
        TrendCard(points = data.chart, range = range, counts = data.counts)
        val breakdowns = data.breakdowns
        val topCaps = breakdowns.topCaps.filter { it.capId != null }
        if (showsCaps) {
            CapHairline()
            TopCapsCard(topCaps, data.counts.caps, onOpenCap)
        }
        CapHairline()
        BreakdownCard(
            title = R.string.viewer_audience,
            tabs =
                listOf(
                    BreakdownTab(
                        R.string.analytics_countries,
                        breakdowns.countries,
                        isCountry = true,
                    ),
                    BreakdownTab(R.string.analytics_cities, breakdowns.cities),
                    BreakdownTab(R.string.analytics_browsers, breakdowns.browsers),
                    BreakdownTab(R.string.analytics_os, breakdowns.operatingSystems),
                    BreakdownTab(R.string.analytics_devices, breakdowns.devices),
                ),
        )
    }
}

@Composable
private fun TopCapsCard(caps: List<AnalyticsBreakdown>, total: Int, onOpenCap: (String) -> Unit) {
    Column(Modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(6.dp)) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Text(
                stringResource(R.string.analytics_top_caps),
                modifier = Modifier.weight(1f).semantics { heading() },
                style = CapType.panelHeading,
            )
            Text(
                stringResource(R.string.analytics_caps) +
                    " · " +
                    NumberFormat.getIntegerInstance().format(total),
                style = CapType.secondary.monospacedDigit(),
                color = CapTheme.colors.onCanvasSecondary,
            )
        }
        if (caps.isEmpty()) {
            Text(
                stringResource(R.string.analytics_no_data),
                style = CapType.bodyText,
                color = CapTheme.colors.onCanvasSecondary,
            )
        }
        caps.take(10).forEachIndexed { index, cap ->
            val id = cap.capId ?: return@forEachIndexed
            val views = NumberFormat.getIntegerInstance().format(cap.views)
            val name = cap.name.ifEmpty { stringResource(R.string.cap_untitled) }
            val description =
                pluralStringResource(R.plurals.analytics_top_cap, cap.views, index + 1, name, views)
            Row(
                modifier =
                    Modifier.fillMaxWidth()
                        .heightIn(min = 60.dp)
                        .clickable(role = Role.Button) { onOpenCap(id) }
                        .padding(vertical = 8.dp)
                        .clearAndSetSemantics {
                            contentDescription = description
                            role = Role.Button
                        },
                horizontalArrangement = Arrangement.spacedBy(12.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text(
                    text = "${index + 1}",
                    modifier = Modifier.widthIn(min = 22.dp),
                    color = CapTheme.colors.onCanvasSecondary,
                    style =
                        CapType.subheadline.copy(fontWeight = FontWeight.Bold).monospacedDigit(),
                )
                Text(
                    text = name,
                    modifier = Modifier.weight(1f),
                    style = CapType.bodyText,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                )
                Icon(
                    painterResource(R.drawable.ic_visibility),
                    contentDescription = null,
                    modifier = Modifier.size(14.dp),
                    tint = CapTheme.colors.onCanvasSecondary,
                )
                Text(
                    text = views,
                    color = CapTheme.colors.onCanvasSecondary,
                    style =
                        CapType.footnote.copy(fontWeight = FontWeight.SemiBold).monospacedDigit(),
                )
                Icon(
                    painterResource(R.drawable.ic_cap_chevron_right),
                    contentDescription = null,
                    modifier = Modifier.size(16.dp),
                    tint = CapTheme.colors.link,
                )
            }
        }
    }
}
