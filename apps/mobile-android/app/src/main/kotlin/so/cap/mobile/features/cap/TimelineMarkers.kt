package so.cap.mobile.features.cap

import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxScope
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.State
import androidx.compose.runtime.key
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.TransformOrigin
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import so.cap.kit.Scrub
import so.cap.kit.TimelineMarker
import so.cap.mobile.designsystem.Avatar

@Composable
internal fun BoxScope.MarkerFaces(
    player: CapPlayer,
    duration: Double,
    markers: List<TimelineMarker>,
    width: Float,
    grow: State<Float>,
) {
    for (marker in markers) {
        key(marker.id) {
            val author = marker.authors.firstOrNull() ?: return@key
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

private val FACE = 32.dp
private val REACH = 48.dp
