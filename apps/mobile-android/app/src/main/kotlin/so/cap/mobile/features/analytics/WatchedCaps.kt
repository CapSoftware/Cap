package so.cap.mobile.features.analytics

import androidx.annotation.StringRes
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
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.onClick
import androidx.compose.ui.semantics.role
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.DpSize
import androidx.compose.ui.unit.dp
import so.cap.kit.AnalyticsMetric
import so.cap.kit.CapId
import so.cap.kit.CapSummary
import so.cap.kit.SafeUrl
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapIconButton
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.LocalCapEnvironment
import so.cap.mobile.designsystem.RemoteImage
import so.cap.mobile.designsystem.RemoteImageRequest
import so.cap.mobile.designsystem.capShared
import so.cap.mobile.designsystem.monospacedDigit
import so.cap.mobile.designsystem.pictureEdge
import so.cap.mobile.designsystem.thumbnailBucket

internal data class WatchedCap(
    val id: String,
    val title: String,
    val views: Int?,
    val summary: CapSummary?,
    val isInAll: Boolean = false,
)

@Composable
internal fun CapPicture(
    id: String,
    summary: CapSummary?,
    size: DpSize,
    modifier: Modifier = Modifier,
) {
    val environment = LocalCapEnvironment.current
    val shape = RoundedCornerShape(10.dp)
    val width = with(LocalDensity.current) { size.width.toPx() }
    val address =
        if (summary != null) summary.thumbnailUrl
        else CapId.parse(id)?.let { "/api/mobile/caps/${it.rawValue}/thumbnail" }
    RemoteImage(
        request =
            SafeUrl.media(address, environment)?.let { url ->
                RemoteImageRequest(
                    url = url,
                    cacheKey =
                        summary?.let {
                            it.thumbnailCacheKey
                                ?: "cap-thumbnail:$id:${it.updatedAt.toEpochMilli()}"
                        } ?: "cap-thumbnail:$id:latest",
                    maxPixelSize = thumbnailBucket(width),
                )
            },
        modifier =
            modifier.capShared("cap-thumb-$id", shape).size(size).clip(shape).pictureEdge(shape),
    ) {
        Box(Modifier.fillMaxSize().background(CapTheme.colors.panel))
    }
}

private const val CAPS_AT_FIRST = 5
private val TwoColumns = 560.dp

@Composable
internal fun WatchedCaps(
    @StringRes title: Int,
    caps: List<WatchedCap>,
    total: Int?,
    format: TrendFormat,
    onOpen: (String) -> Unit,
    modifier: Modifier = Modifier,
    note: String? = null,
) {
    var isOpen by rememberSaveable { mutableStateOf(false) }
    Column(modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(4.dp)) {
        SectionTitle(title, Modifier.padding(bottom = 6.dp), note)
        BoxWithConstraints {
            val atFirst = if (maxWidth >= TwoColumns) CAPS_AT_FIRST + 1 else CAPS_AT_FIRST
            Column {
                CapRows(if (isOpen) caps else caps.take(atFirst), total, format, onOpen)
                if (caps.size > atFirst) ShowMore(caps.size, isOpen) { isOpen = it }
            }
        }
    }
}

@Composable
internal fun CapRows(
    caps: List<WatchedCap>,
    total: Int?,
    format: TrendFormat,
    onOpen: (String) -> Unit,
    onShare: ((CapSummary) -> Unit)? = null,
) {
    BoxWithConstraints {
        val columns = if (maxWidth >= TwoColumns) 2 else 1
        Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
            caps.chunked(columns).forEach { row ->
                Row(horizontalArrangement = Arrangement.spacedBy(40.dp)) {
                    row.forEach { cap ->
                        Row(Modifier.weight(1f), verticalAlignment = Alignment.CenterVertically) {
                            WatchedRow(cap, total, format, Modifier.weight(1f)) { onOpen(cap.id) }
                            if (onShare != null && cap.summary != null) {
                                CapIconButton(
                                    CapIcons.Share,
                                    stringResource(
                                        R.string.analytics_share,
                                        cap.title.ifBlank { stringResource(R.string.cap_untitled) },
                                    ),
                                    onClick = { onShare(cap.summary) },
                                    tint = CapTheme.colors.link,
                                )
                            }
                        }
                    }
                    repeat(columns - row.size) { Spacer(Modifier.weight(1f)) }
                }
            }
        }
    }
}

@Composable
internal fun WatchedRow(
    cap: WatchedCap,
    total: Int?,
    format: TrendFormat,
    modifier: Modifier = Modifier,
    onClick: () -> Unit,
) {
    val colors = CapTheme.colors
    val name = cap.title.ifBlank { stringResource(R.string.cap_untitled) }
    val views =
        cap.views?.let {
            if (cap.isInAll) format.viewsInAll(it) else format.counted(AnalyticsMetric.VIEWS, it)
        }
    val description =
        if (views == null) name else stringResource(R.string.analytics_top_cap, name, views)
    Row(
        modifier
            .fillMaxWidth()
            .clickable(onClick = onClick)
            .heightIn(min = 76.dp)
            .padding(vertical = 6.dp)
            .clearAndSetSemantics {
                contentDescription = description
                role = Role.Button
                onClick {
                    onClick()
                    true
                }
            },
        horizontalArrangement = Arrangement.spacedBy(14.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        CapPicture(cap.id, cap.summary, DpSize(112.dp, 63.dp))
        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
            Text(
                name,
                color = colors.onCanvas,
                style = CapType.rowTitle,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis,
            )
            if (cap.views != null && views != null) {
                Text(
                    if (total == null) views else "$views · ${format.share(cap.views, total)}",
                    color = colors.onCanvasSecondary,
                    style = CapType.secondary.monospacedDigit(),
                    maxLines = 1,
                )
            }
        }
    }
}
