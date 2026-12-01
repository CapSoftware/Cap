package so.cap.mobile.features.cap

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import kotlin.math.abs
import kotlin.math.max
import kotlin.math.sqrt
import so.cap.kit.CapComment
import so.cap.kit.CapFormat
import so.cap.kit.TimelineMarker
import so.cap.kit.TimelineMarkers
import so.cap.mobile.R
import so.cap.mobile.designsystem.Avatar
import so.cap.mobile.designsystem.monospacedDigit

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
        if (!sparse) {
            val fine =
                remember(comments, duration, width) {
                    TimelineMarkers.build(comments, duration, max(20, (width / 5).toInt()))
                }
            DensityLayer(fine)
        }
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
private fun DensityLayer(markers: List<TimelineMarker>) {
    val accent = MaterialTheme.colorScheme.primary
    val peak = (markers.maxOfOrNull { it.count } ?: 1).toDouble()
    Canvas(Modifier.fillMaxSize().clearAndSetSemantics {}) {
        val baseline = size.height - 2.dp.toPx()
        val barWidth = 2.5.dp.toPx()
        for (marker in markers) {
            val height = (3 + 11 * sqrt(marker.count / peak)).toFloat().dp.toPx()
            val x = (size.width * marker.position.toFloat()).coerceIn(1f, max(size.width - 1f, 1f))
            drawRoundRect(
                color = (if (marker.textCount > 0) accent else REACTION_ORANGE).copy(alpha = 0.55f),
                topLeft = Offset(x - barWidth / 2, baseline - height),
                size = Size(barWidth, height),
                cornerRadius = CornerRadius(barWidth / 2),
            )
        }
    }
}

@Composable
private fun MarkerBadge(
    marker: TimelineMarker,
    showsCount: Boolean,
    modifier: Modifier,
    onClick: () -> Unit,
) {
    val label = markerLabel(marker)
    val density = LocalDensity.current
    Box(
        modifier
            .size(BADGE_SIZE.dp)
            .clip(CircleShape)
            .clickable(
                onClickLabel = stringResource(R.string.marker_hint),
                role = Role.Button,
                onClick = onClick,
            )
            .clearAndSetSemantics {
                contentDescription = label
                role = Role.Button
            },
        contentAlignment = Alignment.Center,
    ) {
        val emoji = marker.leadingEmoji
        val author = marker.authors.firstOrNull()
        if (emoji != null) {
            Box(
                Modifier.fillMaxSize()
                    .background(MaterialTheme.colorScheme.surfaceContainerHigh, CircleShape),
                contentAlignment = Alignment.Center,
            ) {
                Text(emoji, fontSize = with(density) { 15.dp.toSp() })
            }
        } else if (author != null) {
            Box(
                Modifier.fillMaxSize()
                    .background(MaterialTheme.colorScheme.background, CircleShape)
                    .padding(1.dp)
            ) {
                Avatar(
                    name = author.name ?: stringResource(R.string.comment_anonymous),
                    imageUrl = author.imageUrl,
                    size = 24.dp,
                )
            }
        }
    }
    if (showsCount && marker.count > 1) {
        Text(
            if (marker.count > 99) "99+" else marker.count.toString(),
            modifier =
                modifier
                    .offset(x = (BADGE_SIZE - 9).dp, y = (-10).dp)
                    .widthIn(min = 15.dp)
                    .background(MaterialTheme.colorScheme.primary, CircleShape)
                    .padding(horizontal = 4.dp)
                    .clearAndSetSemantics {},
            color = Color.White,
            fontSize = with(LocalDensity.current) { 9.dp.toSp() },
            fontWeight = FontWeight.Bold,
            style = MaterialTheme.typography.labelSmall.monospacedDigit(),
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
private const val BADGE_SIZE = 26f
private const val PEAK_GAP = 6f
private const val PEAK_BADGES = 3
private val REACTION_ORANGE = Color(0xFFFF9500)
