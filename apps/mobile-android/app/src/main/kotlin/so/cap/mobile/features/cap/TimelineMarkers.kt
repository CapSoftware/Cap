package so.cap.mobile.features.cap

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxScope
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.State
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.TransformOrigin
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.layout.layout
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import kotlin.math.max
import so.cap.kit.CapFormat
import so.cap.kit.Chapter
import so.cap.kit.Scrub
import so.cap.kit.TimelineMarker
import so.cap.mobile.designsystem.Avatar
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.capTime

@Composable
internal fun BoxScope.MarkerFaces(
    player: CapPlayer,
    duration: Double,
    markers: List<TimelineMarker>,
    width: Float,
    grow: State<Float>,
) {
    for (marker in markers) {
        val author = marker.authors.firstOrNull() ?: continue
        key(marker.id) {
            Box(
                Modifier.align(Alignment.TopStart)
                    .offset {
                        IntOffset(
                            (marker.position * width).toInt() - FACE.roundToPx() / 2,
                            -FACE.roundToPx() - 2.dp.roundToPx(),
                        )
                    }
                    .graphicsLayer {
                        val distance =
                            (player.progress(duration) - marker.position.toFloat()) * width
                        val lift = Scrub.lift(distance, REACH.toPx()) * grow.value
                        alpha = (lift * 2f).coerceAtMost(1f)
                        scaleX = 0.3f + 0.7f * lift
                        scaleY = 0.3f + 0.7f * lift
                        translationY = (1f - lift) * 32.dp.toPx()
                        transformOrigin = TransformOrigin(0.5f, 1f)
                    }
                    .border(2.dp, Color.White, CircleShape)
                    .clearAndSetSemantics {}
            ) {
                Avatar(author.name.orEmpty(), author.imageUrl, size = FACE)
            }
        }
    }
}

/** The time under the finger, riding above the hand and making room for a face that lifts. */
@Composable
internal fun BoxScope.ScrubBubble(
    player: CapPlayer,
    chapters: List<Chapter>,
    duration: Double,
    markers: List<TimelineMarker>,
    width: Float,
    grow: State<Float>,
) {
    val second by
        remember(player) { derivedStateOf { (player.scrubTime ?: player.currentTime).toInt() } }
    val chapter by
        remember(player, chapters) {
            derivedStateOf { chapterAt(chapters, player.scrubTime ?: player.currentTime) }
        }
    Column(
        Modifier.align(Alignment.TopStart)
            .layout { measurable, constraints ->
                val bubble = measurable.measure(constraints.copy(minWidth = 0, minHeight = 0))
                layout(0, 0) {
                    bubble.placeWithLayer(0, -bubble.height) {
                        val hand = player.progress(duration) * width
                        val spill = SPILL.toPx()
                        translationX =
                            (hand - bubble.width / 2f).coerceIn(
                                -spill,
                                (width + spill - bubble.width).coerceAtLeast(-spill),
                            )
                        var lift = 0f
                        for (index in markers.indices) {
                            val away = hand - markers[index].position.toFloat() * width
                            lift = max(lift, Scrub.lift(away, REACH.toPx()))
                        }
                        translationY = -4.dp.toPx() - lift * (FACE + 4.dp).toPx()
                        alpha = grow.value
                    }
                }
            }
            .background(Color.Black.copy(alpha = 0.64f), RoundedCornerShape(12.dp))
            .padding(horizontal = 12.dp, vertical = 6.dp)
            .clearAndSetSemantics {},
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        Text(
            capTime(CapFormat.timestamp(second.toDouble())),
            color = Color.White,
            style = CapType.clock,
        )
        chapter?.let {
            Text(
                it,
                modifier = Modifier.widthIn(max = 200.dp),
                color = Color.White.copy(alpha = 0.86f),
                style = CapType.caption,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
    }
}

private val SPILL = 48.dp
private val FACE = 32.dp
private val REACH = 48.dp
