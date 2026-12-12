package so.cap.mobile.features.cap

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.role
import androidx.compose.ui.unit.dp
import kotlin.math.abs
import kotlin.math.max
import so.cap.kit.CapComment
import so.cap.kit.CapFormat
import so.cap.kit.TimelineMarker
import so.cap.kit.TimelineMarkers
import so.cap.mobile.R

@Composable
internal fun MarkerLayer(
    comments: List<CapComment>,
    duration: Double,
    onSelect: (TimelineMarker) -> Unit,
    modifier: Modifier = Modifier,
) {
    BoxWithConstraints(modifier.fillMaxWidth().height(LAYER_HEIGHT.dp)) {
        val width = maxWidth.value
        val coarse =
            remember(comments, duration, width) {
                TimelineMarkers.build(comments, duration, max(6, (width / 30).toInt()))
            }
        val sparse = coarse.sumOf { it.count } <= max(6, (width / 34).toInt())
        val badges = if (sparse) coarse else markerPeaks(coarse, width, PEAK_BADGES)
        for (marker in badges) {
            val x =
                (width * marker.position.toFloat() - BADGE_SIZE / 2).coerceIn(
                    0f,
                    max(width - BADGE_SIZE, 0f),
                )
            MarkerBadge(
                marker,
                showsCount = sparse,
                modifier = Modifier.align(Alignment.CenterStart).offset(x = x.dp),
                onClick = { onSelect(marker) },
            )
        }
    }
}

internal fun markerPeaks(
    markers: List<TimelineMarker>,
    width: Float,
    limit: Int,
): List<TimelineMarker> {
    val chosen = mutableListOf<TimelineMarker>()
    val byWeight =
        markers.sortedWith(compareByDescending<TimelineMarker> { it.count }.thenBy { it.time })
    for (marker in byWeight) {
        if (chosen.size >= limit) break
        val x = width * marker.position
        if (chosen.all { abs(width * it.position - x) > BADGE_SIZE + PEAK_GAP }) chosen += marker
    }
    return chosen.sortedBy { it.time }
}

@Composable
private fun MarkerBadge(
    marker: TimelineMarker,
    showsCount: Boolean,
    modifier: Modifier,
    onClick: () -> Unit,
) {
    val label = markerLabel(marker)
    val accent = MaterialTheme.colorScheme.primary
    Box(
        modifier
            .size(BADGE_SIZE.dp)
            .clip(CircleShape)
            .clickable(role = Role.Button, onClick = onClick)
            .clearAndSetSemantics {
                contentDescription = label
                role = Role.Button
            },
        contentAlignment = Alignment.Center,
    ) {
        Box(
            Modifier.size(8.dp)
                .clip(CircleShape)
                .then(
                    if (marker.textCount > 0) {
                        Modifier.background(accent, CircleShape)
                    } else {
                        Modifier.border(1.5.dp, accent, CircleShape)
                    }
                )
        )
    }
}

@Composable
private fun markerLabel(marker: TimelineMarker): String {
    val comments =
        marker.textCount
            .takeIf { it > 0 }
            ?.let {
                pluralStringResource(R.plurals.marker_comments, it, it)
            }
    val reactions =
        marker.reactionCount
            .takeIf { it > 0 }
            ?.let {
                pluralStringResource(R.plurals.marker_reactions, it, it)
            }
    val parts =
        if (comments != null && reactions != null) {
            stringResource(R.string.marker_and, comments, reactions)
        } else {
            comments ?: reactions.orEmpty()
        }
    return stringResource(R.string.marker_label, parts, CapFormat.timestamp(marker.time))
}

private const val LAYER_HEIGHT = 30
private const val BADGE_SIZE = 34f
private const val PEAK_GAP = 6f
private const val PEAK_BADGES = 3
private val REACTION_ORANGE = Color(0xFFFF9500)
