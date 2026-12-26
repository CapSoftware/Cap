package so.cap.mobile.features.cap

import android.icu.text.MeasureFormat
import android.icu.util.Measure
import android.icu.util.MeasureUnit
import androidx.compose.animation.core.animateDpAsState
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.focusable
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
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.platform.LocalLocale
import androidx.compose.ui.res.painterResource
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
import androidx.compose.ui.unit.LayoutDirection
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
internal fun spokenTime(time: Double): String {
    val locale = LocalLocale.current.platformLocale
    val formatter =
        remember(locale) { MeasureFormat.getInstance(locale, MeasureFormat.FormatWidth.WIDE) }
    val seconds = time.toLong().coerceAtLeast(0)
    return remember(seconds, formatter) {
        val measures = buildList {
            if (seconds >= 3600) add(Measure(seconds / 3600, MeasureUnit.HOUR))
            if (seconds / 60 % 60 != 0L) add(Measure(seconds / 60 % 60, MeasureUnit.MINUTE))
            if (seconds == 0L || seconds % 60 != 0L) add(Measure(seconds % 60, MeasureUnit.SECOND))
        }
        formatter.formatMeasures(*measures.toTypedArray())
    }
}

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
    val accent = CapTheme.colors.viewerFocus
    val rtl = LocalLayoutDirection.current == LayoutDirection.Rtl
    var focused by remember { mutableStateOf(false) }
    val trackHeight by animateDpAsState(if (dragging) 8.dp else 5.dp, tween(150))
    val thumb by animateDpAsState(if (dragging) 18.dp else 12.dp, tween(150))
    val positionLabel = stringResource(R.string.player_position)
    val positionValue =
        stringResource(
            R.string.player_position_value,
            spokenTime(time),
            spokenTime(duration),
        )
    Column(modifier, verticalArrangement = Arrangement.spacedBy(2.dp)) {
        BoxWithConstraints(
            Modifier.fillMaxWidth()
                .height(CapTheme.touchTarget)
                .then(
                    if (focused) Modifier.border(3.dp, accent, RoundedCornerShape(8.dp))
                    else Modifier
                )
                .semantics {
                    contentDescription = positionLabel
                    stateDescription = positionValue
                    if (duration <= 0.0) return@semantics
                    progressBarRangeInfo =
                        ProgressBarRangeInfo(
                            time.coerceIn(0.0, duration).toFloat(),
                            0f..duration.toFloat(),
                        )
                    setProgress { target ->
                        if (!target.isFinite()) return@setProgress false
                        player.seek(target.toDouble(), play = player.isPlaying)
                        player.controls.show()
                        true
                    }
                }
                .onFocusChanged { focused = it.isFocused }
                .onKeyEvent { event ->
                    if (event.type != KeyEventType.KeyDown || duration <= 0.0)
                        return@onKeyEvent false
                    val direction = if (rtl) -1 else 1
                    when (event.key) {
                        Key.DirectionLeft -> player.skip(-SKIP_SECONDS * direction)
                        Key.DirectionRight -> player.skip(SKIP_SECONDS * direction)
                        else -> return@onKeyEvent false
                    }
                    true
                }
                .focusable(enabled = duration > 0.0)
                .pointerInput(player, rtl) {
                    awaitEachGesture {
                        val down = awaitFirstDown()
                        val total = player.duration ?: return@awaitEachGesture
                        if (total <= 0 || size.width <= 0) return@awaitEachGesture
                        fun position(x: Float): Double {
                            val distance = if (rtl) size.width - x else x
                            return (distance.toDouble() / size.width).coerceIn(0.0, 1.0) * total
                        }
                        if (!player.beginScrub()) return@awaitEachGesture
                        try {
                            player.updateScrub(position(down.position.x))
                            down.consume()
                            while (true) {
                                val change =
                                    awaitPointerEvent().changes.firstOrNull { it.id == down.id }
                                        ?: break
                                if (change.isConsumed) break
                                if (change.position.x != change.previousPosition.x) {
                                    player.updateScrub(position(change.position.x))
                                }
                                change.consume()
                                if (!change.pressed) break
                            }
                        } finally {
                            player.endScrub()
                        }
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
                val inactive = Color.White.copy(alpha = 0.28f)
                val active = Color.White
                val chapterGap = CapTheme.colors.viewer
                Canvas(
                    Modifier.fillMaxWidth().height(36.dp).semantics { hideFromAccessibility() }
                ) {
                    fun at(fraction: Float) = size.width * (if (rtl) 1f - fraction else fraction)
                    val track = 11.dp.toPx()
                    val ticks = 5 * (size.width / 46.dp.toPx()).toInt().coerceAtLeast(1)
                    drawLine(inactive, Offset(0f, track), Offset(size.width, track), 2.dp.toPx())
                    drawLine(
                        active,
                        Offset(at(0f), track),
                        Offset(at(progress), track),
                        2.dp.toPx(),
                    )
                    for (index in 0..ticks) {
                        val major = index % 5 == 0
                        val x = at(index.toFloat() / ticks)
                        drawLine(
                            color = active.copy(alpha = if (major) 0.72f else 0.4f),
                            start = Offset(x, 18.dp.toPx()),
                            end = Offset(x, if (major) 34.dp.toPx() else 26.dp.toPx()),
                            strokeWidth = if (major) 1.5.dp.toPx() else 1.dp.toPx(),
                        )
                    }
                    for (position in chapterGaps(chapters, duration)) {
                        val gapX = at(position.toFloat())
                        drawRect(
                            color = chapterGap,
                            topLeft = Offset(gapX - 1.dp.toPx(), track - 1.dp.toPx()),
                            size = Size(2.dp.toPx(), 2.dp.toPx()),
                        )
                    }
                }
                Image(
                    painterResource(R.drawable.ic_cap_time_marker),
                    contentDescription = null,
                    modifier = Modifier.offset(x = width * progress - 7.dp).size(14.dp, 36.dp),
                )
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
