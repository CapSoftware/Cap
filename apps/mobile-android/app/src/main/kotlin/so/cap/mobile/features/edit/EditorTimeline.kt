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
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.wrapContentHeight
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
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
import androidx.compose.ui.layout.layout
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.ProgressBarRangeInfo
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.onClick
import androidx.compose.ui.semantics.progressBarRangeInfo
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.setProgress
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import java.util.Locale
import kotlin.math.abs
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import so.cap.kit.CapFormat
import so.cap.kit.EditRange
import so.cap.kit.EditTimeline
import so.cap.kit.TrimEdge
import so.cap.kit.TrimTouch
import so.cap.kit.TrimTrack
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapType

private const val HEIGHT = 51f
private const val BORDER = 5f
private const val HANDLE = TrimTrack.HANDLE_WIDTH.toFloat()
private const val CORNER = 4.5f
private val Accent = Color(0xFFFFCC00)
private val Chrome = Color(0xFF6C6C6F)
private val ReadoutFill = Color(0.5f, 0.49f, 0.535f, 0.92f)
private const val ACCESSIBILITY_STEP = 0.5

@Composable
internal fun EditorTimeline(
    model: TimelineEditing,
    filmstrip: Filmstrip?,
    aspect: Float,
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
                    .alpha(if (model.previewUnavailable) 0.35f else 1f)
                    .clickable(
                        enabled = !model.previewUnavailable,
                        role = Role.Button,
                        onClick = model::togglePlay,
                    )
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
            val scope = rememberCoroutineScope()
            val strip = remember(model) { StripState(model, scope) }
            strip.filmstrip = filmstrip
            strip.aspect = aspect
            strip.width = maxWidth.value
            Strip(strip)
            strip.trimmedTime?.let { Readout(it, strip.track) }
        }
    }
}

private sealed interface Drag {
    data object Scrub : Drag

    data class Trim(val clip: Int, val edge: TrimEdge) : Drag
}

private class StripState(val model: TimelineEditing, private val scope: CoroutineScope) {
    var filmstrip: Filmstrip? = null
    var aspect = 9f / 16f
    var width = 0f
    var drag: Drag? by mutableStateOf(null)
        private set

    var zoom: TrimTrack.Zoom? by mutableStateOf(null)
        private set

    private var hold: Job? = null

    val track: TrimTrack
        get() =
            TrimTrack(model.displayedTimeline.sourceDuration, (width - 2 * HANDLE).toDouble(), zoom)

    val trimmedTime: Double?
        get() {
            val trim = drag as? Drag.Trim ?: return null
            val clip = model.displayedTimeline.clips.getOrNull(trim.clip) ?: return null
            return if (trim.edge == TrimEdge.START) clip.start else clip.end
        }

    fun begin(origin: Double, position: Double) {
        val timeline = model.timeline
        val index = model.activeClip
        if (index == null) {
            scrub()
            return
        }
        val track = track
        val playhead =
            timeline.locate(model.outputTime)?.let {
                track.playheadPosition(model.playheadSource, timeline.clips[it.index])
            }
        val touch =
            track.touch(
                origin,
                position,
                timeline.clips[index],
                timeline.earliestStart(index),
                timeline.latestEnd(index),
                playhead,
            )
        when (touch) {
            TrimTouch.Scrub -> scrub()
            is TrimTouch.Handle -> {
                drag = Drag.Trim(index, touch.edge)
                model.beginTrim()
            }
        }
    }

    private fun scrub() {
        drag = Drag.Scrub
        model.beginScrub()
    }

    fun move(position: Double) {
        val track = track
        when (val current = drag) {
            Drag.Scrub -> model.scrubSource(track.time(position))
            is Drag.Trim -> {
                model.trim(
                    current.clip,
                    current.edge,
                    track.time(track.edge(current.edge, position)),
                )
                zoomWhenHeld(current)
            }
            null -> {}
        }
    }

    private fun zoomWhenHeld(trim: Drag.Trim) {
        hold?.cancel()
        if (zoom != null) return
        hold = scope.launch {
            delay((TrimTrack.HOLD_DELAY * 1000).toLong())
            if (drag != trim) return@launch
            val time = trimmedTime ?: return@launch
            filmstrip?.loadDetail(time)
            zoom = TrimTrack.Zoom(time, track.position(time))
        }
    }

    fun finish() {
        hold?.cancel()
        hold = null
        when (val current = drag) {
            Drag.Scrub -> model.endScrub()
            is Drag.Trim -> {
                zoom = null
                filmstrip?.cancelDetail()
                model.endTrim(current.clip, current.edge)
            }
            null -> {}
        }
        drag = null
    }

    fun tap(position: Double) {
        val shown = model.displayedTimeline
        val time = track.time(position).coerceIn(0.0, shown.sourceDuration)
        if (shown.clips.size > 1) model.select(shown.clipIndex(time))
        model.seekSource(time)
    }
}

@Composable
private fun Strip(strip: StripState) {
    val model = strip.model
    val width = strip.width
    val shown = model.displayedTimeline
    val track = strip.track
    val active = model.activeClip?.takeIf { it in shown.clips.indices }
    val timelineLabel = stringResource(R.string.editor_timeline)
    Box(
        Modifier.fillMaxSize()
            .clip(RoundedCornerShape(topEnd = CORNER.dp, bottomEnd = CORNER.dp))
            .background(Chrome)
            .testTag("editor-timeline")
            .semantics { contentDescription = timelineLabel }
            .pointerInput(strip) { stripGestures(strip) }
    ) {
        Box(Modifier.offset(y = BORDER.dp).fillMaxWidth().height((HEIGHT - 2 * BORDER).dp)) {
            FilmStrip(
                filmstrip = strip.filmstrip,
                track = track,
                aspect = strip.aspect,
                inset = HANDLE.dp,
                modifier = Modifier.fillMaxSize(),
            )
            Cuts(shown, track, width)
        }
        if (active != null) {
            TrimFrame(shown.clips[active], lit = !shown.isUnchanged || model.isTrimming, track)
        }
        val located = shown.locate(model.outputTime)
        if (located != null && !model.isTrimming) {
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
        if (active != null) HandleMarks(model, active, shown.clips[active], track)
    }
}

private suspend fun PointerInputScope.stripGestures(strip: StripState) {
    val threshold = TrimTrack.DRAG_THRESHOLD.dp.toPx()
    awaitEachGesture {
        val down = awaitFirstDown()
        val origin = down.position.x / density - HANDLE
        var started = false
        while (true) {
            val event = awaitPointerEvent()
            val change = event.changes.firstOrNull { it.id == down.id } ?: break
            val position = change.position.x / density - HANDLE
            if (!change.pressed) {
                if (!started) strip.tap(position.toDouble())
                break
            }
            if (!started && abs(change.position.x - down.position.x) < threshold) continue
            if (!started) {
                started = true
                val reach =
                    if (position < origin) -TrimTrack.DRAG_THRESHOLD else TrimTrack.DRAG_THRESHOLD
                strip.begin(origin.toDouble(), origin + reach)
            }
            change.consume()
            strip.move(position.toDouble())
        }
        if (started) strip.finish()
    }
}

@Composable
private fun Readout(time: Double, track: TrimTrack) {
    val x = HANDLE + track.position(time).toFloat()
    Box(
        Modifier.offset(x = (x - 0.5f).dp, y = (-22).dp)
            .size(1.dp, 18.dp)
            .background(Color.White)
            .clearAndSetSemantics {}
    )
    Text(
        text = clock(time),
        color = Color.White,
        style = CapType.subheadline.copy(fontSize = 14.sp, fontFeatureSettings = "tnum"),
        modifier =
            Modifier.layout { measurable, constraints ->
                    val placeable =
                        measurable.measure(constraints.copy(minWidth = 0, maxWidth = Int.MAX_VALUE))
                    layout(0, 0) {
                        placeable.place(
                            (x.dp.roundToPx() - placeable.width / 2),
                            (-44).dp.roundToPx() - placeable.height / 2,
                        )
                    }
                }
                .background(ReadoutFill, RoundedCornerShape(5.dp))
                .height(22.dp)
                .padding(horizontal = 6.5.dp)
                .wrapContentHeight()
                .clearAndSetSemantics {},
    )
}

@Composable
private fun HandleMarks(model: TimelineEditing, index: Int, clip: EditRange, track: TrimTrack) {
    for (edge in TrimEdge.entries) {
        val time = if (edge == TrimEdge.START) clip.start else clip.end
        val x = HANDLE + track.position(time).toFloat()
        val label =
            stringResource(
                if (edge == TrimEdge.START) R.string.editor_trim_start else R.string.editor_trim_end
            )
        val value = seconds(time)
        Box(
            Modifier.offset(x = (if (edge == TrimEdge.START) x - HANDLE else x).dp)
                .size(HANDLE.dp, HEIGHT.dp)
                .semantics {
                    contentDescription = label
                    stateDescription = value
                    progressBarRangeInfo =
                        ProgressBarRangeInfo(time.toFloat(), 0f..track.duration.toFloat())
                    setProgress { target ->
                        val step = if (target > time) ACCESSIBILITY_STEP else -ACCESSIBILITY_STEP
                        model.beginTrim()
                        model.trim(index, edge, time + step)
                        model.endTrim(index, edge)
                        true
                    }
                }
        )
    }
}

private fun clock(time: Double): String {
    val minutes = (time / 60).toInt()
    return String.format(Locale.ROOT, "%02d:%05.2f", minutes, time - minutes * 60)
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
private fun ClipMarks(
    model: TimelineEditing,
    timeline: EditTimeline,
    track: TrimTrack,
    width: Float,
) {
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
