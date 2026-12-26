package so.cap.mobile.features.studio

import android.graphics.Typeface
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.rememberSplineBasedDecay
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.systemGestureExclusion
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableDoubleStateOf
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.graphics.nativeCanvas
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalFontFamilyResolver
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.ProgressBarRangeInfo
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.progressBarRangeInfo
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.setProgress
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.font.FontWeight
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.flow.filterNotNull
import kotlinx.coroutines.launch
import so.cap.kit.CapFormat
import so.cap.kit.CaptionTrack
import so.cap.kit.StudioTrack
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.rememberCapHaptics

/** What the timeline shows of the recording, kept in the project's folder between visits. */
class TimelineMedia(val frames: FilmFrames, val sound: FilmSound)

/**
 * The film of the whole edit, moving under a hand that stands still. Below it are only the lanes
 * this project has something in. What is picked is [StudioEditorModel.selection].
 */
@Composable
fun StudioTimeline(
    model: StudioEditorModel,
    modifier: Modifier = Modifier,
    media: TimelineMedia? = null,
    captions: CaptionTrack? = null,
    interactive: Boolean = true,
) {
    val density = LocalDensity.current
    val scope = rememberCoroutineScope()
    val decay = rememberSplineBasedDecay<Float>()
    val haptics = rememberCapHaptics()
    val screen = model.project.recording.screen
    val zoom = rememberSaveable(model) { mutableDoubleStateOf(0.0) }
    val view =
        remember(model, density, haptics) {
            TimelineView(
                model,
                scope,
                decay,
                haptics,
                density.density,
                tileWidth(screen, density.density),
                zoom,
            )
        }
    val lanes = timelineLanes(model, captions)
    val clips = model.timeline.clips
    SideEffect {
        view.show(lanes)
        view.notice(clips)
        view.sound = media?.sound?.peaks
    }
    val colors = CapTheme.colors
    val fonts = LocalFontFamilyResolver.current
    val caption by fonts.resolve(CapType.caption.fontFamily, FontWeight.Normal)
    val strong by fonts.resolve(CapType.control.fontFamily, FontWeight.Medium)
    val painter =
        remember(view, media, colors, caption, strong, density.fontScale) {
            TimelinePainter(
                view,
                media?.frames,
                media?.sound,
                colors,
                caption as Typeface,
                strong as Typeface,
                density.density * density.fontScale.coerceAtMost(LARGEST_LABEL),
            )
        }
    TimelineMotion(view, painter, media)
    val name = stringResource(R.string.editor_timeline)
    val place =
        stringResource(
            R.string.timeline_place,
            CapFormat.timestamp(view.restedAt),
            CapFormat.timestamp(model.timeline.outputDuration),
        )
    Box(
        modifier
            .then(if (interactive) Modifier else Modifier.clearAndSetSemantics {})
            .testTag("studio-timeline")
            .semantics {
                contentDescription = name
                stateDescription = place
                progressBarRangeInfo =
                    ProgressBarRangeInfo(
                        view.restedAt.toFloat(),
                        0f..model.timeline.outputDuration.toFloat().coerceAtLeast(0.001f),
                    )
                setProgress { target ->
                    if (model.isPlaying) model.pause()
                    model.seek(target.toDouble())
                    true
                }
            }
            .onSizeChanged { view.resized(it.width, it.height) }
            .then(
                if (interactive)
                    Modifier.systemGestureExclusion().pointerInput(view) { timelineGestures(view) }
                else Modifier
            )
            .clipToBounds()
            .drawBehind { painter.draw(drawContext.canvas.nativeCanvas) }
    ) {
        if (interactive) TimelineAccess(view, Modifier.fillMaxSize())
    }
}

/** Runs everything on the timeline that moves by itself. Nothing here recomposes while it does. */
@Composable
private fun TimelineMotion(view: TimelineView, painter: TimelinePainter, media: TimelineMedia?) {
    val emphasis = remember(view) { Animatable(0f) }
    val rise = remember(media) { Animatable(if (media?.sound?.peaks == null) 0f else 1f) }
    var arriving by remember { mutableFloatStateOf(0f) }
    SideEffect {
        painter.emphasis = { emphasis.value }
        painter.soundRise = { rise.value }
        painter.arriving = { arriving }
    }
    LaunchedEffect(view) { view.follow() }
    LaunchedEffect(painter) { rehearse(painter) }
    LaunchedEffect(view) { snapshotFlow { view.filmTarget }.collectLatest(view::settleFilm) }
    LaunchedEffect(view) {
        snapshotFlow { view.grip?.label != null }
            .collectLatest { view.bubble.animateTo(if (it) 1f else 0f, CapMotion.snappy()) }
    }
    LaunchedEffect(view, painter) {
        snapshotFlow { view.model.activeClip }
            .collectLatest { clip ->
                if (painter.pick(clip ?: -1)) emphasis.snapTo(0f)
                emphasis.animateTo(1f, CapMotion.snappy())
            }
    }
    LaunchedEffect(view) {
        snapshotFlow { view.model.isScrubbing && view.grip == null }
            .collectLatest { view.clock.animateTo(if (it) 1f else 0f, CapMotion.snappy()) }
    }
    if (media == null) return
    LaunchedEffect(view, media) {
        launch { snapshotFlow { view.look() }.filterNotNull().collect(media.frames::look) }
        launch {
            snapshotFlow { media.frames.revision }
                .collectLatest {
                    arriving = 0f
                    androidx.compose.animation.core.animate(0f, 1f) { value, _ -> arriving = value }
                }
        }
        launch {
            snapshotFlow { media.sound.peaks }
                .collectLatest {
                    view.sound = it
                    if (it != null) rise.animateTo(1f, CapMotion.smooth())
                }
        }
    }
}

/** The widest picture on the film: the recording's own shape, cropped when it is tall or wide. */
internal fun tileWidth(screen: StudioTrack, density: Float): Float {
    val shape = if (screen.height > 0) screen.width.toFloat() / screen.height else 1f
    return TimelineView.REFERENCE_FILM * density * (shape * 1.5f).coerceIn(0.8f, 1.78f)
}

private const val LARGEST_LABEL = 1.3f
