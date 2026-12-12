package so.cap.mobile.features.cap

import androidx.compose.animation.core.animateDpAsState
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.ProgressBarRangeInfo
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.hideFromAccessibility
import androidx.compose.ui.semantics.progressBarRangeInfo
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.setProgress
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import so.cap.kit.CapFormat
import so.cap.kit.Chapter
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.monospacedDigit

enum class TimelineStyle {
    Inline,
    Overlay,
}

internal fun chapterGaps(chapters: List<Chapter>, duration: Double): List<Double> =
    if (duration <= 0) emptyList()
    else chapters.drop(1).filter { it.start > 0 && it.start < duration }.map { it.start / duration }

internal fun chapterAt(chapters: List<Chapter>, time: Double): String? =
    chapters.lastOrNull { it.start <= time }?.title

@Composable
fun PlayerTimeline(
    player: CapPlayer,
    chapters: List<Chapter>,
    modifier: Modifier = Modifier,
    style: TimelineStyle = TimelineStyle.Inline,
) {
    val light = style == TimelineStyle.Overlay
    val duration = player.duration ?: 0.0
    val time = player.scrubTime ?: player.currentTime
    val progress = if (duration > 0) (time / duration).coerceIn(0.0, 1.0).toFloat() else 0f
    val dragging = player.isScrubbing
    val haptics = LocalHapticFeedback.current
    val accent = MaterialTheme.colorScheme.primary
    val trackHeight by animateDpAsState(if (dragging) 8.dp else 5.dp, tween(150))
    val thumb by animateDpAsState(if (dragging) 18.dp else 12.dp, tween(150))
    val positionLabel = stringResource(R.string.player_position)
    val positionValue =
        stringResource(
            R.string.player_position_value,
            CapFormat.timestamp(time),
            CapFormat.timestamp(duration),
        )
    Column(modifier, verticalArrangement = Arrangement.spacedBy(2.dp)) {
        BoxWithConstraints(
            Modifier.fillMaxWidth()
                .height(if (light) 28.dp else 36.dp)
                .semantics {
                    contentDescription = positionLabel
                    stateDescription = positionValue
                    progressBarRangeInfo =
                        ProgressBarRangeInfo(
                            time.toFloat(),
                            0f..duration.toFloat().coerceAtLeast(0f),
                        )
                    setProgress { target ->
                        player.skip(if (target >= time) SKIP_SECONDS else -SKIP_SECONDS)
                        true
                    }
                }
                .pointerInput(player) {
                    awaitEachGesture {
                        val down = awaitFirstDown()
                        val total = player.duration ?: return@awaitEachGesture
                        if (total <= 0 || size.width <= 0) return@awaitEachGesture
                        fun fraction(x: Float) = (x / size.width).coerceIn(0f, 1f) * total
                        if (!player.beginScrub()) return@awaitEachGesture
                        haptics.performHapticFeedback(HapticFeedbackType.SegmentTick)
                        player.updateScrub(fraction(down.position.x))
                        down.consume()
                        while (true) {
                            val change = awaitPointerEvent().changes.first()
                            if (!change.pressed) break
                            player.updateScrub(fraction(change.position.x))
                            change.consume()
                        }
                        player.endScrub()
                        haptics.performHapticFeedback(HapticFeedbackType.SegmentTick)
                    }
                },
            contentAlignment = Alignment.CenterStart,
        ) {
            val width = maxWidth
            if (light) {
                Box(
                    Modifier.fillMaxWidth()
                        .height(trackHeight)
                        .background(Color.White.copy(alpha = 0.3f), CircleShape)
                )
                Box(
                    Modifier.width(maxOf(5.dp, width * progress))
                        .height(trackHeight)
                        .background(accent, CircleShape)
                )
                for (position in chapterGaps(chapters, duration)) {
                    Box(
                        Modifier.offset(x = width * position.toFloat() - 1.dp)
                            .width(2.dp)
                            .height(trackHeight)
                            .background(Color.Black.copy(alpha = 0.5f))
                    )
                }
                Box(
                    Modifier.offset {
                            val x =
                                (width * progress - thumb / 2).coerceIn(
                                    0.dp,
                                    (width - thumb).coerceAtLeast(0.dp),
                                )
                            IntOffset(x.roundToPx(), 0)
                        }
                        .size(thumb)
                        .shadow(3.dp, CircleShape)
                        .background(Color.White, CircleShape)
                        .border(2.dp, accent, CircleShape)
                )
            } else {
                val inactive = CapTheme.colors.dialKnurl
                val active = MaterialTheme.colorScheme.onSurface
                val chapterGap = MaterialTheme.colorScheme.background
                Canvas(
                    Modifier.fillMaxWidth().height(36.dp).semantics { hideFromAccessibility() }
                ) {
                    val spacing = 7.dp.toPx()
                    val tickWidth = 1.dp.toPx()
                    val tickHeight = 12.dp.toPx()
                    val baseline = size.height
                    val progressX = size.width * progress
                    var x = 0f
                    while (x <= size.width) {
                        drawLine(
                            color = if (x <= progressX) active else inactive,
                            start = Offset(x, baseline - tickHeight),
                            end = Offset(x, baseline),
                            strokeWidth = tickWidth,
                        )
                        x += spacing
                    }
                    for (position in chapterGaps(chapters, duration)) {
                        val gapX = size.width * position.toFloat()
                        drawRect(
                            color = chapterGap,
                            topLeft = Offset(gapX - 1.dp.toPx(), baseline - tickHeight),
                            size = Size(2.dp.toPx(), tickHeight),
                        )
                    }
                    val indexWidth = 2.dp.toPx()
                    val centre = progressX.coerceIn(indexWidth / 2, size.width - indexWidth / 2)
                    drawRoundRect(
                        color = active,
                        topLeft = Offset(centre - indexWidth / 2, baseline - 22.dp.toPx()),
                        size = Size(indexWidth, 22.dp.toPx()),
                        cornerRadius = CornerRadius(indexWidth / 2),
                    )
                }
            }
            val scrub = player.scrubTime
            if (dragging && scrub != null) {
                Column(
                    Modifier.offset(
                            x =
                                (width * progress - 45.dp).coerceIn(
                                    0.dp,
                                    (width - 110.dp).coerceAtLeast(0.dp),
                                ),
                            y = (-34).dp,
                        )
                        .widthIn(max = 180.dp)
                        .background(
                            MaterialTheme.colorScheme.surfaceContainerHigh,
                            RoundedCornerShape(50),
                        )
                        .padding(horizontal = 10.dp, vertical = 5.dp)
                        .semantics { hideFromAccessibility() },
                    horizontalAlignment = Alignment.CenterHorizontally,
                ) {
                    Text(
                        CapFormat.timestamp(scrub),
                        style =
                            CapType.subheadline
                                .copy(fontWeight = FontWeight.SemiBold)
                                .monospacedDigit(),
                    )
                    chapterAt(chapters, scrub)?.let {
                        Text(
                            it,
                            style = CapType.caption2,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }
                }
            }
        }
        if (light) {
            Row(Modifier.fillMaxWidth().semantics { hideFromAccessibility() }) {
                val color = Color.White.copy(alpha = 0.85f)
                val labelStyle =
                    CapType.caption2.copy(fontWeight = FontWeight.Medium).monospacedDigit()
                Text(CapFormat.timestamp(time), color = color, style = labelStyle)
                Spacer(Modifier.weight(1f))
                player.duration?.let {
                    Text(
                        "-" + CapFormat.timestamp((it - time).coerceAtLeast(0.0)),
                        color = color,
                        style = labelStyle,
                    )
                }
            }
        }
    }
}

private const val SKIP_SECONDS = 10.0
