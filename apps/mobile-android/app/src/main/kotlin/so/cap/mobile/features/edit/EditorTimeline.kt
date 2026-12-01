package so.cap.mobile.features.edit

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.RoundRect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.PathFillType
import androidx.compose.ui.input.pointer.PointerInputScope
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.input.pointer.positionChange
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.onClick
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.unit.dp
import java.util.Locale
import kotlin.math.abs
import so.cap.kit.CapFormat
import so.cap.kit.EditRange
import so.cap.kit.EditTimeline
import so.cap.kit.TrimTrack
import so.cap.mobile.R

private const val HEIGHT = 51f
private const val BORDER = 5f
private const val HANDLE = TrimTrack.HANDLE_WIDTH.toFloat()
private const val CORNER = 4.5f
private val Accent = Color(0xFFFFCC00)
private val Chrome = Color(0xFF6C6C6F)

@Composable
internal fun EditorTimeline(
    model: EditorModel,
    preview: EditorPreview?,
    modifier: Modifier = Modifier,
) {
    Row(modifier.height(HEIGHT.dp), horizontalArrangement = Arrangement.spacedBy(1.dp)) {
        val label =
            stringResource(if (model.isPlaying) R.string.player_pause else R.string.player_play)
        Box(
            modifier =
                Modifier.width(47.dp)
                    .fillMaxHeight()
                    .background(
                        Chrome,
                        RoundedCornerShape(topStart = CORNER.dp, bottomStart = CORNER.dp),
                    )
                    .clickable(role = Role.Button, onClick = model::togglePlay)
                    .semantics { contentDescription = label },
            contentAlignment = Alignment.Center,
        ) {
            Icon(
                painterResource(
                    if (model.isPlaying) R.drawable.ic_pause else R.drawable.ic_play_arrow
                ),
                contentDescription = null,
                tint = Color.White,
                modifier = Modifier.size(24.dp),
            )
        }
        BoxWithConstraints(Modifier.weight(1f).fillMaxHeight()) {
            Strip(model, preview, maxWidth.value)
        }
    }
}

private sealed interface Drag {
    data object Scrub : Drag
}

@Composable
private fun Strip(model: EditorModel, preview: EditorPreview?, width: Float) {
    val shown = model.displayedTimeline
    val track = TrimTrack(shown.sourceDuration, (width - 2 * HANDLE).toDouble())
    val active = model.activeClip?.takeIf { it in shown.clips.indices }
    val timelineLabel = stringResource(R.string.editor_timeline)
    val currentTrack by rememberUpdatedState(track)
    Box(
        Modifier.fillMaxSize()
            .clip(RoundedCornerShape(topEnd = CORNER.dp, bottomEnd = CORNER.dp))
            .background(Chrome)
            .testTag("editor-timeline")
            .semantics { contentDescription = timelineLabel }
            .pointerInput(model, width) { stripGestures(model) { currentTrack } }
    ) {
        Box(Modifier.offset(y = BORDER.dp).fillMaxWidth().height((HEIGHT - 2 * BORDER).dp)) {
            FilmStrip(
                filmstrip = preview?.filmstrip,
                track = track,
                aspect = preview?.videoAspect ?: (9f / 16f),
                inset = HANDLE.dp,
                modifier = Modifier.fillMaxSize(),
            )
            Cuts(shown, track, width)
        }
        if (active != null) TrimFrame(shown.clips[active], lit = !shown.isUnchanged, track)
        val located = shown.locate(model.outputTime)
        if (located != null) {
            val centre = track.playheadPosition(model.playheadSource, shown.clips[located.index])
            val playhead = stringResource(R.string.editor_playhead)
            val value = seconds(model.playheadSource)
            Box(
                Modifier.offset(
                        x = (HANDLE + centre - TrimTrack.PLAYHEAD_WIDTH / 2).toFloat().dp,
                        y = 3.33.dp,
                    )
                    .size(TrimTrack.PLAYHEAD_WIDTH.toFloat().dp, (HEIGHT - 6.67f).dp)
                    .shadow(
                        1.dp,
                        RoundedCornerShape(50),
                        ambientColor = Color.Black,
                        spotColor = Color.Black,
                    )
                    .background(Color.White, RoundedCornerShape(50))
                    .semantics {
                        contentDescription = playhead
                        stateDescription = value
                    }
            )
        }
        ClipMarks(model, shown, track, width)
    }
}

private suspend fun PointerInputScope.stripGestures(model: EditorModel, track: () -> TrimTrack) {
    val threshold = TrimTrack.DRAG_THRESHOLD.dp.toPx()
    awaitEachGesture {
        val down = awaitFirstDown()
        val origin = down.position.x
        var drag: Drag? = null
        while (true) {
            val event = awaitPointerEvent()
            val change = event.changes.firstOrNull { it.id == down.id } ?: break
            if (!change.pressed) {
                if (drag == null) tap(model, track(), change.position.x / density)
                break
            }
            val x = change.position.x
            if (drag == null && abs(x - origin) < threshold) continue
            if (drag == null) drag = Drag.Scrub.also { model.beginScrub() }
            change.consume()
            if (change.positionChange() == Offset.Zero) continue
            model.scrubSource(track().time((x / density - HANDLE).toDouble()))
        }
        if (drag == Drag.Scrub) model.endScrub()
    }
}

private fun tap(model: EditorModel, track: TrimTrack, x: Float) {
    val shown = model.displayedTimeline
    val time = track.time((x - HANDLE).toDouble()).coerceIn(0.0, shown.sourceDuration)
    if (shown.clips.size > 1) model.select(shown.clipIndex(time))
    model.seekSource(time)
}

private fun span(from: Double, to: Double, track: TrimTrack, width: Float): Pair<Float, Float> {
    val low = (HANDLE + track.position(from).toFloat()).coerceIn(0f, width)
    val high = (HANDLE + track.position(to).toFloat()).coerceIn(0f, width)
    return low to maxOf(0f, high - low)
}

@Composable
private fun Cuts(timeline: EditTimeline, track: TrimTrack, width: Float) {
    Canvas(Modifier.fillMaxSize()) {
        val points = 1.dp.toPx()
        for (range in timeline.removedRanges) {
            val (x, w) = span(range.start, range.end, track, width)
            drawRect(
                Color.Black.copy(alpha = 0.6f),
                Offset(x * points, 0f),
                Size(w * points, size.height),
            )
        }
        timeline.clips.zipWithNext { previous, clip ->
            val x = HANDLE + track.position(clip.start).toFloat()
            if (abs(clip.start - previous.end) < 1e-6 && x > 0 && x < width) {
                drawRect(Color.Black, Offset((x - 1) * points, 0f), Size(2 * points, size.height))
            }
        }
    }
}

@Composable
private fun TrimFrame(clip: EditRange, lit: Boolean, track: TrimTrack) {
    val start = HANDLE + track.position(clip.start).toFloat()
    val end = HANDLE + track.position(clip.end).toFloat()
    if (lit) {
        Canvas(Modifier.fillMaxSize()) {
            val points = 1.dp.toPx()
            val path =
                Path().apply {
                    fillType = PathFillType.EvenOdd
                    addRoundRect(
                        RoundRect(
                            Rect(
                                (start - HANDLE) * points,
                                0f,
                                (end + HANDLE) * points,
                                size.height,
                            ),
                            CornerRadius(CORNER * points),
                        )
                    )
                    addRect(
                        Rect(
                            start * points,
                            BORDER * points,
                            end * points,
                            size.height - BORDER * points,
                        )
                    )
                }
            drawPath(path, Accent)
        }
    }
    val tint = if (lit) Color.Black else Color.White
    Chevron(R.drawable.ic_chevron_left, start - HANDLE, tint)
    Chevron(R.drawable.ic_chevron_right, end, tint)
}

@Composable
private fun Chevron(icon: Int, x: Float, tint: Color) {
    Box(
        Modifier.offset(x = x.dp).size(HANDLE.dp, HEIGHT.dp).clearAndSetSemantics {},
        contentAlignment = Alignment.Center,
    ) {
        Icon(
            painterResource(icon),
            contentDescription = null,
            tint = tint,
            modifier = Modifier.size(24.dp),
        )
    }
}

@Composable
private fun ClipMarks(model: EditorModel, timeline: EditTimeline, track: TrimTrack, width: Float) {
    timeline.clips.forEachIndexed { index, clip ->
        val (x, w) = span(clip.start, clip.end, track, width)
        val label =
            stringResource(
                R.string.editor_clip_label,
                index + 1,
                CapFormat.timestamp(clip.duration),
            )
        Box(
            Modifier.offset(x = x.dp).size(maxOf(1f, w).dp, HEIGHT.dp).semantics {
                contentDescription = label
                role = Role.Button
                selected = model.selectedClip == index
                onClick {
                    model.select(index)
                    true
                }
            }
        )
    }
}

internal fun seconds(time: Double): String = String.format(Locale.ROOT, "%.3f seconds", time)
