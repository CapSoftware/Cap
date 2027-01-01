package so.cap.mobile.features.cap

import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.core.animateDpAsState
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.max
import androidx.compose.ui.unit.min
import so.cap.kit.TranscriptCue

@Composable
internal fun CaptionOverlay(player: CapPlayer, cues: List<TranscriptCue>, raised: Boolean) {
    val caption by
        remember(player, cues) {
            derivedStateOf {
                val time = player.currentTime
                TranscriptCue.active(cues, time)?.caption(time)?.ifEmpty { null }
            }
        }
    BoxWithConstraints(Modifier.fillMaxSize().clearAndSetSemantics {}) {
        val videoHeight = videoHeight(maxWidth, maxHeight, player.videoAspect)
        val videoBottom = maxHeight - (maxHeight - videoHeight) / 2
        val lift = if (raised) videoHeight * 0.18f else max(8.dp, videoHeight * 0.05f)
        val gap by animateDpAsState(maxHeight - videoBottom + lift, tween(200))
        val fontSize = (maxWidth * 0.04f).coerceIn(15.dp, 24.dp)
        val density = LocalDensity.current
        AnimatedContent(
            targetState = caption.takeIf { player.captionsEnabled },
            modifier = Modifier.align(Alignment.BottomCenter).padding(bottom = gap),
            transitionSpec = { fadeIn(tween(150)) togetherWith fadeOut(tween(150)) },
            contentKey = { it != null },
            label = "caption",
        ) { shown ->
            if (shown == null) return@AnimatedContent
            Text(
                shown,
                modifier =
                    Modifier.widthIn(max = min(maxWidth * 0.92f, 620.dp))
                        .background(
                            Color.Black.copy(alpha = 0.62f),
                            RoundedCornerShape(fontSize * 0.35f),
                        )
                        .padding(horizontal = fontSize * 0.55f, vertical = fontSize * 0.25f),
                color = Color.White,
                fontSize = with(density) { fontSize.toSp() },
                lineHeight = with(density) { (fontSize * 1.2f + 2.dp).toSp() },
                fontWeight = FontWeight.Medium,
                textAlign = TextAlign.Center,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis,
            )
        }
    }
}

private fun videoHeight(width: Dp, height: Dp, aspect: Float): Dp {
    if (width <= 0.dp || height <= 0.dp || aspect <= 0f) return height
    return if (width / height > aspect) height else width / aspect
}
