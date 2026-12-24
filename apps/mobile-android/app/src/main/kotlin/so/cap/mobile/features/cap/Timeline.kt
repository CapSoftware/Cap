package so.cap.mobile.features.cap

import android.icu.text.MeasureFormat
import android.icu.util.Measure
import android.icu.util.MeasureUnit
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.border
import androidx.compose.foundation.focusable
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.systemGestureExclusion
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.platform.LocalLocale
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.CustomAccessibilityAction
import androidx.compose.ui.semantics.ProgressBarRangeInfo
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.customActions
import androidx.compose.ui.semantics.progressBarRangeInfo
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.setProgress
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp
import kotlin.math.abs
import kotlinx.coroutines.delay
import kotlinx.coroutines.isActive
import so.cap.kit.CapComment
import so.cap.kit.CapFormat
import so.cap.kit.Chapter
import so.cap.kit.CommentKind
import so.cap.kit.TimelineMarker
import so.cap.kit.TimelineMarkers
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.drawCapHand
import so.cap.mobile.designsystem.monospacedDigit
import so.cap.mobile.designsystem.rememberCapHaptics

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

/** Where people reacted, from 0 to 1 along the video, as heights from 0 to 1. */
internal fun reactionLevels(
    comments: List<CapComment>,
    duration: Double,
    buckets: Int,
): FloatArray {
    val levels = FloatArray(buckets)
    if (duration <= 0 || buckets == 0) return levels
    for (comment in comments) {
        val time = comment.timestamp ?: continue
        if (comment.type != CommentKind.EMOJI || time < 0) continue
        levels[(time / duration * buckets).toInt().coerceIn(0, buckets - 1)] += 1f
    }
    val most = levels.max()
    if (most == 0f) return levels
    for (index in levels.indices) {
        if (levels[index] > 0f) levels[index] = 0.35f + 0.65f * levels[index] / most
    }
    return levels
}

@Composable
internal fun PlayerTimeline(
    player: CapPlayer,
    chapters: List<Chapter>,
    comments: List<CapComment>,
    onMarker: (TimelineMarker) -> Unit,
    modifier: Modifier = Modifier,
    trackModifier: Modifier = Modifier,
) {
    CompositionLocalProvider(LocalLayoutDirection provides LayoutDirection.Ltr) {
        Row(
            modifier.fillMaxWidth().height(ViewerSizes.timeline),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            val large = LocalDensity.current.fontScale >= 1.5f
            val style = (if (large) CapType.label else CapType.secondary).monospacedDigit()
            val elapsed by
                remember(player) {
                    derivedStateOf { player.scrubTime?.toInt() ?: player.second }
                }
            Text(
                CapFormat.timestamp(elapsed.toDouble()),
                modifier =
                    Modifier.padding(start = 16.dp).widthIn(min = 32.dp).clearAndSetSemantics {},
                color = Color.White,
                style = style,
            )
            Track(
                player,
                chapters,
                comments,
                onMarker,
                Modifier.weight(1f).padding(horizontal = 12.dp).then(trackModifier),
            )
            Text(
                CapFormat.timestamp(player.duration ?: 0.0),
                modifier =
                    Modifier.padding(end = 16.dp).widthIn(min = 32.dp).clearAndSetSemantics {},
                color = Color.White.copy(alpha = 0.72f),
                style = style,
                textAlign = TextAlign.End,
            )
        }
    }
}

@Composable
private fun Track(
    player: CapPlayer,
    chapters: List<Chapter>,
    comments: List<CapComment>,
    onMarker: (TimelineMarker) -> Unit,
    modifier: Modifier,
) {
    val duration = player.duration ?: 0.0
    val haptics = rememberCapHaptics()
    val colors = CapTheme.colors
    val select by rememberUpdatedState(onMarker)
    var focused by remember { mutableStateOf(false) }
    val grow = animateFloatAsState(if (player.isScrubbing) 1f else 0f, CapMotion.snappy())
    BoxWithConstraints(
        modifier
            .fillMaxHeight()
            .systemGestureExclusion()
            .then(
                if (focused) Modifier.border(3.dp, colors.focus, RoundedCornerShape(8.dp))
                else Modifier
            )
            .timelineSemantics(player, chapters, comments)
            .onFocusChanged { focused = it.isFocused }
            .onKeyEvent { event ->
                if (event.type != KeyEventType.KeyDown || duration <= 0.0) return@onKeyEvent false
                when (event.key) {
                    Key.DirectionLeft -> player.skip(-CapPlayer.SKIP_SECONDS)
                    Key.DirectionRight -> player.skip(CapPlayer.SKIP_SECONDS)
                    else -> return@onKeyEvent false
                }
                true
            }
            .focusable(enabled = duration > 0.0)
    ) {
        val width = constraints.maxWidth.toFloat()
        val density = LocalDensity.current
        val markers =
            remember(comments, duration, width) {
                val buckets = (width / with(density) { 26.dp.toPx() }).toInt().coerceAtLeast(1)
                TimelineMarkers.build(
                    comments.filter { it.type == CommentKind.TEXT },
                    duration,
                    buckets,
                )
            }
        val levels =
            remember(comments, duration, width) {
                val buckets = (width / with(density) { 6.dp.toPx() }).toInt().coerceAtLeast(1)
                reactionLevels(comments, duration, buckets)
            }
        val stops =
            remember(chapters, duration) {
                floatArrayOf(0f) + chapterGaps(chapters, duration).map { it.toFloat() } + 1f
            }
        val currentMarkers by rememberUpdatedState(markers)
        val currentStops by rememberUpdatedState(stops)
        LaunchedEffect(player, player.isPlaying, duration, width) {
            if (!player.isPlaying || duration <= 0 || width <= 0f) return@LaunchedEffect
            val step = (duration * 1000 / width).toLong().coerceIn(33, 250)
            while (isActive) {
                player.drawFrame(step)
                delay(step)
            }
        }
        Box(
            Modifier.fillMaxWidth()
                .fillMaxHeight()
                .pointerInput(player) {
                    awaitEachGesture {
                        val down = awaitFirstDown()
                        val total = player.duration ?: return@awaitEachGesture
                        if (total <= 0 || size.width <= 0) return@awaitEachGesture
                        fun time(x: Float) = (x.toDouble() / size.width).coerceIn(0.0, 1.0) * total
                        if (!player.beginScrub()) return@awaitEachGesture
                        haptics.tick()
                        var moved = false
                        var finished = false
                        var x = down.position.x
                        try {
                            player.updateScrub(time(x))
                            down.consume()
                            while (true) {
                                val change =
                                    awaitPointerEvent().changes.firstOrNull { it.id == down.id }
                                        ?: break
                                if (change.isConsumed) break
                                val next = change.position.x
                                if (abs(next - down.position.x) > viewConfiguration.touchSlop)
                                    moved = true
                                if (next != x) {
                                    if (crosses(x, next, size.width, currentStops, currentMarkers))
                                        haptics.detent()
                                    x = next
                                    player.updateScrub(time(x))
                                }
                                change.consume()
                                if (!change.pressed) {
                                    finished = true
                                    break
                                }
                            }
                        } finally {
                            val near = 14.dp.toPx()
                            val marker =
                                if (moved || !finished) null
                                else
                                    currentMarkers
                                        .minByOrNull { abs(it.position * size.width - x) }
                                        ?.takeIf { abs(it.position * size.width - x) < near }
                            if (marker != null) player.updateScrub(marker.time)
                            player.endScrub(cancelled = !finished)
                            marker?.let(select)
                        }
                    }
                }
                .drawBehind {
                    drawTrack(
                        player,
                        duration,
                        stops,
                        levels,
                        markers,
                        grow.value,
                        colors.viewerFocus,
                    )
                    drawCapHand(
                        tip =
                            Offset(
                                player.progress(duration) * size.width,
                                trackY() + (9 + 2 * grow.value).dp.toPx(),
                            ),
                        length = (31 + 5 * grow.value).dp.toPx(),
                        color = colors.playhead,
                        headWidth = (11 + 2 * grow.value).dp,
                    )
                }
        )
        val lifting by remember { derivedStateOf { grow.value > 0f } }
        if (lifting) {
            MarkerFaces(player, duration, markers, width, grow)
            ScrubBubble(player, chapters, duration, markers, width, grow)
        }
    }
}

private fun crosses(
    from: Float,
    to: Float,
    width: Int,
    stops: FloatArray,
    markers: List<TimelineMarker>,
): Boolean {
    val low = minOf(from, to) / width
    val high = maxOf(from, to) / width
    return stops.any { it > low && it <= high && it > 0f && it < 1f } ||
        markers.any { it.position > low && it.position <= high }
}

internal fun CapPlayer.progress(duration: Double): Float =
    if (duration <= 0) 0f else (drawnMillis / 1000.0 / duration).coerceIn(0.0, 1.0).toFloat()

/** How far down the timeline its line runs, and how tall a full bar of reactions stands on it. */
internal const val TRACK_LINE = 0.62f
internal val REACTION_BAR = 8.dp

private fun DrawScope.trackY() = size.height * TRACK_LINE

private fun DrawScope.drawTrack(
    player: CapPlayer,
    duration: Double,
    stops: FloatArray,
    levels: FloatArray,
    markers: List<TimelineMarker>,
    grow: Float,
    comment: Color,
) {
    val y = trackY()
    val thickness = (3 + 2 * grow).dp.toPx()
    val played = player.progress(duration)
    val buffered =
        if (duration <= 0) 0f
        else (player.bufferedMillis / 1000.0 / duration).coerceIn(0.0, 1.0).toFloat()
    val slot = size.width / levels.size
    val floor = y - thickness / 2 - 2.dp.toPx()
    for (index in levels.indices) {
        if (levels[index] == 0f) continue
        val tall = levels[index] * (REACTION_BAR + 3.dp * grow).toPx()
        drawRoundRect(
            Color.White.copy(alpha = if ((index + 0.5f) / levels.size <= played) 0.6f else 0.3f),
            topLeft = Offset(index * slot + slot * 0.2f, floor - tall),
            size = Size(slot * 0.6f, tall),
            cornerRadius = CornerRadius(slot * 0.3f),
        )
    }
    val gap = 1.5.dp.toPx()
    for (index in 0 until stops.size - 1) {
        val start = stops[index]
        val end = stops[index + 1]
        val left = start * size.width + if (index == 0) 0f else gap
        val right = end * size.width - if (index == stops.size - 2) 0f else gap
        bar(left, right, y, thickness, Color.White.copy(alpha = 0.24f))
        bar(left, minOf(right, buffered * size.width), y, thickness, Color.White.copy(alpha = 0.2f))
        bar(left, minOf(right, played * size.width), y, thickness, Color.White)
    }
    for (marker in markers) {
        val center = Offset(marker.position.toFloat() * size.width, y)
        drawCircle(Color.Black.copy(alpha = 0.4f), 5.5.dp.toPx(), center)
        drawCircle(comment, 4.dp.toPx(), center)
    }
}

private fun DrawScope.bar(left: Float, right: Float, y: Float, thickness: Float, color: Color) {
    if (right <= left) return
    drawRoundRect(
        color,
        topLeft = Offset(left, y - thickness / 2),
        size = Size(right - left, thickness),
        cornerRadius = CornerRadius(thickness / 2),
    )
}

@Composable
private fun Modifier.timelineSemantics(
    player: CapPlayer,
    chapters: List<Chapter>,
    comments: List<CapComment>,
): Modifier {
    val duration = player.duration ?: 0.0
    val time = player.second.toDouble()
    val label = stringResource(R.string.player_position)
    val value =
        stringResource(R.string.player_position_value, spokenTime(time), spokenTime(duration))
    val nextComment = stringResource(R.string.viewer_next_comment)
    val previousComment = stringResource(R.string.viewer_previous_comment)
    val nextChapter = stringResource(R.string.viewer_next_chapter)
    val moments =
        remember(comments) {
            comments
                .filter { it.type == CommentKind.TEXT }
                .mapNotNull { it.timestamp }
                .distinct()
                .sorted()
        }
    fun jump(target: () -> Double?): () -> Boolean = {
        val found = target()
        if (found != null) player.seek(found, play = player.wantsToPlay)
        found != null
    }
    return semantics {
        contentDescription = label
        stateDescription = value
        if (duration <= 0.0) return@semantics
        progressBarRangeInfo =
            ProgressBarRangeInfo(
                time.coerceIn(0.0, duration).toFloat(),
                0f..duration.toFloat(),
            )
        setProgress { target ->
            if (!target.isFinite()) return@setProgress false
            player.seek(target.toDouble(), play = player.wantsToPlay)
            player.controls.show()
            true
        }
        customActions = buildList {
            if (moments.isNotEmpty()) {
                add(
                    CustomAccessibilityAction(
                        nextComment,
                        jump { moments.firstOrNull { it > player.currentTime + 0.5 } },
                    )
                )
                add(
                    CustomAccessibilityAction(
                        previousComment,
                        jump { moments.lastOrNull { it < player.currentTime - 1.5 } },
                    )
                )
            }
            if (chapters.size > 1) {
                add(
                    CustomAccessibilityAction(
                        nextChapter,
                        jump {
                            chapters.firstOrNull { it.start > player.currentTime + 0.5 }?.start
                        },
                    )
                )
            }
        }
    }
}
