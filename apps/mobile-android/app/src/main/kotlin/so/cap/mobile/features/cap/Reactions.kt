package so.cap.mobile.features.cap

import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.FastOutSlowInEasing
import androidx.compose.animation.core.tween
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.key
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.MotionDurationScale
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.min
import kotlinx.coroutines.delay
import so.cap.kit.CapFormat
import so.cap.kit.Reactions
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.monospacedDigit

@Composable
internal fun ReactionBar(model: CapDetailModel, player: CapPlayer?, modifier: Modifier = Modifier) {
    val haptics = LocalHapticFeedback.current
    val density = LocalDensity.current
    Row(
        modifier.fillMaxWidth().horizontalScroll(rememberScrollState()),
        horizontalArrangement = Arrangement.spacedBy(6.dp, Alignment.CenterHorizontally),
    ) {
        for (emoji in Reactions.emojis) {
            val label = stringResource(R.string.reaction_label, emoji)
            val reactHint = stringResource(R.string.reaction_hint)
            Box(
                Modifier.defaultMinSize(CapTheme.touchTarget, CapTheme.touchTarget)
                    .clip(CircleShape)
                    .background(CapTheme.colors.panel)
                    .clickable(onClickLabel = reactHint, role = Role.Button) {
                        haptics.performHapticFeedback(HapticFeedbackType.ContextClick)
                        model.react(emoji, player?.currentTime ?: 0.0)
                    }
                    .semantics { contentDescription = label },
                contentAlignment = Alignment.Center,
            ) {
                Text(
                    emoji,
                    fontSize = with(density) { min(22.dp * fontScale, 30.dp).toSp() },
                    modifier = Modifier.clearAndSetSemantics {},
                )
            }
        }
    }
}

@Composable
internal fun ReactionCounts(
    model: CapDetailModel,
    player: CapPlayer?,
    modifier: Modifier = Modifier,
) {
    Row(
        modifier.fillMaxWidth().horizontalScroll(rememberScrollState()),
        horizontalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        val firstHint = stringResource(R.string.reaction_count_hint)
        for (item in model.reactionCounts) {
            val label =
                pluralStringResource(R.plurals.reaction_count, item.count, item.count, item.emoji)
            Text(
                "${item.emoji} ${CapFormat.count(item.count)}",
                modifier =
                    Modifier.defaultMinSize(CapTheme.touchTarget, CapTheme.touchTarget)
                        .clip(CircleShape)
                        .background(CapTheme.colors.panel)
                        .then(
                            if (player != null && item.firstTime != null) {
                                Modifier.clickable(onClickLabel = firstHint, role = Role.Button) {
                                    player.seek(item.firstTime)
                                }
                            } else Modifier
                        )
                        .clearAndSetSemantics { contentDescription = label }
                        .padding(horizontal = 12.dp, vertical = 14.dp),
                color = CapTheme.colors.onCanvas,
                style = CapType.secondary.monospacedDigit(),
            )
        }
    }
}

@Composable
internal fun BurstLayer(model: CapDetailModel, aspect: Float) {
    Box(
        Modifier.fillMaxSize().clearAndSetSemantics {},
        contentAlignment = Alignment.Center,
    ) {
        BoxWithConstraints(Modifier.aspectRatio(aspect)) {
            for (burst in model.bursts) {
                key(burst.id) {
                    BurstView(burst, maxWidth, maxHeight) { model.finishBurst(burst.id) }
                }
            }
        }
    }
}

@Composable
private fun BurstView(
    burst: CapDetailModel.ReactionBurst,
    width: Dp,
    height: Dp,
    onFinish: () -> Unit,
) {
    val density = LocalDensity.current
    val progress = remember { Animatable(0f) }
    val reduceMotion =
        rememberCoroutineScope().coroutineContext[MotionDurationScale]?.scaleFactor == 0f
    LaunchedEffect(burst.id) {
        if (reduceMotion) {
            delay(BURST_MILLIS.toLong())
        } else {
            progress.animateTo(1f, tween(BURST_MILLIS, easing = FastOutSlowInEasing))
        }
        delay(BURST_TAIL_MILLIS)
        onFinish()
    }
    val size = min(height * 0.22f, 44.dp)
    Text(
        burst.emoji,
        fontSize = with(density) { size.toSp() },
        modifier =
            Modifier.graphicsLayer {
                val shown = progress.value
                val scale = 0.5f + 0.65f * shown
                scaleX = scale
                scaleY = scale
                alpha = 1f - shown
                translationX = (width * burst.lane.toFloat()).toPx() - size.toPx() / 2
                translationY = (height * (0.78f - 0.66f * shown)).toPx() - size.toPx() / 2
            },
    )
}

private const val BURST_MILLIS = 1500
private const val BURST_TAIL_MILLIS = 50L
