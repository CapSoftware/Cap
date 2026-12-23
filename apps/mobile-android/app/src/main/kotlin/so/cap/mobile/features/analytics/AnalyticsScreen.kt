package so.cap.mobile.features.analytics

import androidx.compose.foundation.ScrollState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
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
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.DpSize
import androidx.compose.ui.unit.TextUnit
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import java.time.Instant
import kotlinx.coroutines.launch
import so.cap.kit.AnalyticsData
import so.cap.kit.AnalyticsMetric
import so.cap.kit.AnalyticsRange
import so.cap.kit.CapApiError
import so.cap.kit.Space
import so.cap.kit.SpaceKind
import so.cap.mobile.R
import so.cap.mobile.app.SessionModel
import so.cap.mobile.designsystem.CapButton
import so.cap.mobile.designsystem.CapButtonSize
import so.cap.mobile.designsystem.CapButtonStyle
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapMenu
import so.cap.mobile.designsystem.CapMenuItem
import so.cap.mobile.designsystem.CapScreen
import so.cap.mobile.designsystem.CapSegmented
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.features.analytics.AnalyticsModel.State

private enum class PaneLayout {
    Single,
    Wide,
    Double,
    Short,
}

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
    val scroll = rememberScrollState()
    BoxWithConstraints(Modifier.fillMaxSize()) {
        val layout =
            when {
                maxWidth >= 600.dp && maxHeight < 500.dp -> PaneLayout.Short
                maxWidth >= 840.dp -> PaneLayout.Double
                maxWidth >= 600.dp -> PaneLayout.Wide
                else -> PaneLayout.Single
            }
        val showsMetrics = model.state != State.ProRequired
        CapScreen(
            title = stringResource(R.string.tab_analytics),
            onBack = onBack,
            scrollState = scroll,
            actions = {
                if (layout == PaneLayout.Short && showsMetrics) {
                    MetricTabs(model, Modifier.padding(end = 24.dp))
                }
                if (model.scope == AnalyticsScope.Organization) SpaceChooser(model, session)
            },
        ) { padding ->
            Refreshable(model, padding) {
                AnalyticsBody(model, session, layout, padding, scroll, onOpenCap)
            }
        }
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun Refreshable(
    model: AnalyticsModel,
    padding: PaddingValues,
    content: @Composable () -> Unit,
) {
    val scope = rememberCoroutineScope()
    var isPulling by remember { mutableStateOf(false) }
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
        modifier = Modifier.fillMaxSize().padding(top = padding.calculateTopPadding()),
    ) {
        content()
    }
}

@Composable
private fun AnalyticsBody(
    model: AnalyticsModel,
    session: SessionModel,
    layout: PaneLayout,
    padding: PaddingValues,
    scroll: ScrollState,
    onOpenCap: (String) -> Unit,
) {
    val format = rememberTrendFormat()
    val direction = LocalLayoutDirection.current
    val edges =
        Modifier.padding(
            start = padding.calculateLeftPadding(direction) + CapTheme.compactMargin,
            end = padding.calculateRightPadding(direction) + CapTheme.compactMargin,
        )
    val bottom = padding.calculateBottomPadding()
    if (model.state == State.ProRequired) {
        Column(Modifier.fillMaxSize().verticalScroll(scroll).then(edges).padding(bottom = bottom)) {
            CapSubject(model, session)
            NeedsPro(model, session, format, onOpenCap)
        }
        return
    }
    if (layout == PaneLayout.Single || layout == PaneLayout.Wide) {
        Column(Modifier.fillMaxSize().verticalScroll(scroll).then(edges).padding(bottom = bottom)) {
            CapSubject(model, session)
            MetricTabs(model)
            val fontScale = LocalDensity.current.fontScale
            val tall = if (layout == PaneLayout.Wide) 340.dp else 256.dp
            Lead(model, format, Modifier.height(tall + 24.dp * (fontScale - 1f)))
            Spacer(Modifier.height(40.dp))
            Details(model, session, format, onOpenCap)
        }
        return
    }
    Row(Modifier.fillMaxSize().then(edges), horizontalArrangement = Arrangement.spacedBy(40.dp)) {
        Column(Modifier.weight(1.15f).fillMaxHeight().padding(bottom = bottom)) {
            CapSubject(model, session)
            if (layout == PaneLayout.Double) MetricTabs(model)
            Lead(
                model,
                format,
                Modifier.weight(1f, fill = false).heightIn(max = 460.dp).fillMaxHeight(),
                size = if (layout == PaneLayout.Short) 44.sp else HeadlineSize,
            )
        }
        Column(
            Modifier.weight(1f).fillMaxHeight().verticalScroll(scroll).padding(bottom = bottom)
        ) {
            Details(model, session, format, onOpenCap)
        }
    }
}

@Composable
private fun CapSubject(model: AnalyticsModel, session: SessionModel) {
    val scope = model.scope as? AnalyticsScope.Cap ?: return
    val id = scope.id.rawValue
    Row(
        Modifier.fillMaxWidth().padding(top = 4.dp, bottom = 8.dp),
        horizontalArrangement = Arrangement.spacedBy(12.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        CapPicture(id, session.knownCap(id), DpSize(80.dp, 45.dp))
        Text(
            scope.title.ifBlank { stringResource(R.string.cap_untitled) },
            modifier = Modifier.weight(1f),
            color = CapTheme.colors.onCanvas,
            style = CapType.rowTitle,
            maxLines = 2,
            overflow = TextOverflow.Ellipsis,
        )
    }
}

@Composable
private fun MetricTabs(model: AnalyticsModel, modifier: Modifier = Modifier) {
    val metrics =
        if (model.scope == AnalyticsScope.Organization) AnalyticsMetric.entries
        else AnalyticsMetric.entries - AnalyticsMetric.CAPS
    WordTabs(
        metrics,
        model.metric,
        onSelect = { model.metric = it },
        label = { stringResource(it.title) },
        modifier = modifier,
    )
}

@Composable
private fun Lead(
    model: AnalyticsModel,
    format: TrendFormat,
    modifier: Modifier,
    size: TextUnit = HeadlineSize,
) {
    val shown = model.shown
    val failure = model.state as? State.Failed
    val numbers = 12.dp + with(LocalDensity.current) { (size * 1.04f).toDp() + 48.sp.toDp() }
    when {
        failure != null -> {
            Box(Modifier.heightIn(min = numbers)) {
                Failure(failure.error) { model.load(force = true) }
            }
            ChartPlaceholder(modifier)
        }
        shown == null -> {
            LeadPlaceholder(size)
            ChartPlaceholder(modifier)
        }
        else -> {
            val wider =
                when (shown.range) {
                    AnalyticsRange.DAY -> AnalyticsRange.WEEK
                    AnalyticsRange.WEEK -> AnalyticsRange.MONTH
                    AnalyticsRange.MONTH,
                    AnalyticsRange.LIFETIME -> AnalyticsRange.LIFETIME
                }
            TrendPanel(
                shown,
                model.loaded(wider),
                isComparing = model.loaded(wider) == null && model.isLoading(wider),
                model.metric,
                format,
                isPending = shown.range != model.range,
                onZoom = { step ->
                    val next = AnalyticsRange.entries.getOrNull(model.range.ordinal + step)
                    if (next != null) model.select(next)
                    next != null
                },
                modifier,
                size,
            )
        }
    }
    Spacer(Modifier.height(16.dp))
    RangePicker(model)
    val problem = model.problem
    if (problem != null && shown != null) {
        Stale(problem, format.age(shown.snapshot.fetchedAt, Instant.now())) {
            model.load(force = true)
        }
    }
}

@Composable
private fun RangePicker(model: AnalyticsModel) {
    val isLarge = LocalDensity.current.fontScale > 1.15f
    CapSegmented(
        options = AnalyticsRange.entries,
        selected = model.range,
        onSelect = model::select,
    ) { range ->
        stringResource(
            when (range) {
                AnalyticsRange.DAY ->
                    if (isLarge) R.string.analytics_range_day_short
                    else R.string.analytics_range_day
                AnalyticsRange.WEEK ->
                    if (isLarge) R.string.analytics_range_week_short
                    else R.string.analytics_range_week
                AnalyticsRange.MONTH ->
                    if (isLarge) R.string.analytics_range_month_short
                    else R.string.analytics_range_month
                AnalyticsRange.LIFETIME ->
                    if (isLarge) R.string.analytics_range_all_short
                    else R.string.analytics_range_all
            }
        )
    }
}

@Composable
private fun SpaceChooser(model: AnalyticsModel, session: SessionModel) {
    val organization =
        session.bootstrap
            ?.organizations
            ?.firstOrNull { it.id == session.organizationId }
            ?.name
            ?.takeIf { it.isNotBlank() } ?: return
    val spaces: List<Space> = session.spaces.filter { it.kind == SpaceKind.SPACE }
    val name = spaces.firstOrNull { it.id == model.spaceId }?.name ?: organization
    if (spaces.isEmpty()) {
        Text(
            name,
            modifier = Modifier.widthIn(max = 160.dp).padding(end = CapTheme.compactMargin),
            color = CapTheme.colors.onCanvasSecondary,
            style = CapType.bodyText,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
        return
    }
    var isOpen by remember { mutableStateOf(false) }
    val label = stringResource(R.string.analytics_space_choose, name)
    Box(Modifier.padding(end = 8.dp)) {
        CapButton(
            onClick = { isOpen = true },
            modifier = Modifier.semantics { contentDescription = label },
            style = CapButtonStyle.Plain,
            size = CapButtonSize.Medium,
        ) {
            Text(
                name,
                modifier = Modifier.widthIn(max = 148.dp),
                color = CapTheme.colors.onCanvas,
                style = CapType.control,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            Icon(
                painterResource(CapIcons.ChevronDown),
                null,
                Modifier.size(18.dp),
                tint = CapTheme.colors.onCanvasSecondary,
            )
        }
        CapMenu(isOpen, onDismiss = { isOpen = false }) {
            val everything = stringResource(R.string.analytics_space_all, organization)
            (listOf(null to everything) + spaces.map { it.id to it.name }).forEach { (id, title) ->
                CapMenuItem(
                    title,
                    onClick = {
                        isOpen = false
                        model.spaceId = id
                    },
                    selected = id == model.spaceId,
                )
            }
        }
    }
}

@Composable
private fun Details(
    model: AnalyticsModel,
    session: SessionModel,
    format: TrendFormat,
    onOpenCap: (String) -> Unit,
) {
    val shown = model.shown
    if (shown == null) {
        if (model.state == State.Loading) DetailsPlaceholder()
        return
    }
    val data = shown.snapshot.data
    if (data.counts.views == 0) {
        NothingWatched(model, session, format, onOpenCap)
        return
    }
    Column(verticalArrangement = Arrangement.spacedBy(40.dp)) {
        if (model.scope == AnalyticsScope.Organization) {
            val caps =
                data.breakdowns.topCaps.mapNotNull { row ->
                    val id = row.capId ?: return@mapNotNull null
                    WatchedCap(id, row.name, row.views, session.knownCap(id))
                }
            if (caps.isNotEmpty()) {
                WatchedCaps(
                    R.string.analytics_most_watched,
                    caps,
                    data.counts.views,
                    format,
                    onOpenCap,
                )
            }
        }
        AudienceSections(data, format)
        val dayStart = format.dayStart(Instant.now())
        if (dayStart != null && shown.range != AnalyticsRange.DAY) {
            Text(
                stringResource(R.string.analytics_utc_days, dayStart),
                color = CapTheme.colors.onCanvasSecondary,
                style = CapType.secondary,
            )
        }
    }
}

@Composable
private fun AudienceSections(data: AnalyticsData, format: TrendFormat) {
    val rows = data.breakdowns
    val views = data.counts.views
    val places: @Composable (Modifier) -> Unit = {
        Audience(
            R.string.analytics_viewers_from,
            listOf(
                AudienceTab(R.string.analytics_countries, rows.countries, isCountry = true),
                AudienceTab(R.string.analytics_cities, rows.cities),
            ),
            views,
            format,
            it,
        )
    }
    val devices: @Composable (Modifier) -> Unit = {
        Audience(
            R.string.analytics_viewers_use,
            listOf(
                AudienceTab(R.string.analytics_devices, rows.devices),
                AudienceTab(R.string.analytics_os, rows.operatingSystems),
                AudienceTab(R.string.analytics_browsers, rows.browsers),
            ),
            views,
            format,
            it,
        )
    }
    BoxWithConstraints {
        if (maxWidth >= 560.dp) {
            Row(horizontalArrangement = Arrangement.spacedBy(40.dp)) {
                places(Modifier.weight(1f))
                devices(Modifier.weight(1f))
            }
        } else {
            Column(verticalArrangement = Arrangement.spacedBy(40.dp)) {
                places(Modifier)
                devices(Modifier)
            }
        }
    }
}

@Composable
private fun Stale(problem: CapApiError, age: String, onRetry: () -> Unit) {
    Row(
        Modifier.fillMaxWidth().padding(top = 8.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(
            stringResource(
                if (problem == CapApiError.Offline || problem is CapApiError.Transport)
                    R.string.analytics_stale_offline
                else R.string.analytics_stale,
                age,
            ),
            modifier = Modifier.weight(1f),
            color = CapTheme.colors.onCanvasSecondary,
            style = CapType.secondary,
        )
        CapButton(
            stringResource(R.string.analytics_try_again),
            onRetry,
            style = CapButtonStyle.Plain,
            size = CapButtonSize.Medium,
        )
    }
}
