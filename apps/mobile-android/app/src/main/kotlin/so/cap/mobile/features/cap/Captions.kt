package so.cap.mobile.features.cap

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.animateDpAsState
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.offset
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
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.max
import androidx.compose.ui.unit.min
import so.cap.kit.TranscriptCue
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapType

@Composable
internal fun CaptionOverlay(
    player: CapPlayer,
    cues: List<TranscriptCue>,
    aspect: Float,
    lift: Dp,
    buttons: Boolean,
    crowded: Boolean,
    modifier: Modifier = Modifier,
) {
    if (!player.captionsEnabled) return
    val caption by
        remember(player, cues) {
            derivedStateOf {
                val time = player.scrubTime ?: player.currentTime
                TranscriptCue.active(cues, time)?.caption(time)?.ifEmpty { null }
            }
        }
    BoxWithConstraints(modifier.fillMaxSize().clearAndSetSemantics {}) {
        val picture = min(maxHeight, maxWidth / aspect)
        val below = (maxHeight - picture) / 2
        val rest = below + max(10.dp, picture * 0.05f)
        // A wide screen has room for the words between the buttons.
        val clear = if (buttons && maxWidth < BETWEEN_BUTTONS) lift + BUTTONS else lift
        val gap by animateDpAsState(max(rest, clear), CapMotion.smooth())
        val fontSize = (maxWidth * 0.038f).coerceIn(15.dp, 24.dp)
        val density = LocalDensity.current
        val last = remember { arrayOf("") }
        caption?.let { last[0] = it }
        // On a small picture the controls fill the lower half, so the words change ends.
        val atTop = crowded && picture < 300.dp
        for (top in listOf(false, true)) {
            AnimatedVisibility(
                visible = caption != null && atTop == top,
                modifier =
                    if (top)
                        Modifier.align(Alignment.TopCenter).offset {
                            IntOffset(0, below.roundToPx() + 8.dp.roundToPx())
                        }
                    else
                        Modifier.align(Alignment.BottomCenter).offset {
                            IntOffset(0, -gap.roundToPx())
                        },
                enter = fadeIn(CapMotion.fade()),
                exit = fadeOut(CapMotion.fade()),
            ) {
                Text(
                    last[0],
                    modifier =
                        Modifier.widthIn(max = min(maxWidth * 0.9f, WIDEST_LINE))
                            .background(
                                Color.Black.copy(alpha = 0.72f),
                                RoundedCornerShape(fontSize * 0.45f),
                            )
                            .padding(horizontal = fontSize * 0.6f, vertical = fontSize * 0.28f),
                    color = Color.White,
                    fontFamily = CapType.bodyText.fontFamily,
                    fontSize = with(density) { fontSize.toSp() },
                    lineHeight = with(density) { (fontSize * 1.3f).toSp() },
                    fontWeight = FontWeight.Medium,
                    textAlign = TextAlign.Center,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                )
            }
        }
    }
}

private val WIDEST_LINE = 580.dp
private val BUTTONS = 56.dp
private val BETWEEN_BUTTONS = WIDEST_LINE + 220.dp
