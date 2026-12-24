package so.cap.mobile.features.studio

import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableDoubleStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import java.io.IOException
import kotlin.coroutines.cancellation.CancellationException
import kotlin.math.roundToLong
import kotlin.time.Duration.Companion.milliseconds
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import so.cap.kit.EditRange
import so.cap.kit.EditTimeline
import so.cap.kit.InsetSpan
import so.cap.kit.SocialAspect
import so.cap.kit.Studio
import so.cap.kit.StudioChange
import so.cap.kit.StudioLayout
import so.cap.kit.StudioProject
import so.cap.kit.StudioZoom
import so.cap.kit.TrimEdge
import so.cap.kit.UndoHistory
import so.cap.kit.ZoomSegment
import so.cap.kit.changingHidden
import so.cap.kit.editingReframe
import so.cap.kit.reframed
import so.cap.mobile.features.edit.PreviewListener
import so.cap.mobile.features.edit.PreviewPlayback
import so.cap.mobile.features.edit.TimelineEditing

class StudioEditorModel(
    initial: StudioProject,
    private val scope: CoroutineScope,
    private val onChange: (StudioProject) -> Unit,
) : TimelineEditing, PreviewListener {
    enum class Tool {
        BACKGROUND,
        ZOOM,
        WORDS,
        CAPTIONS,
        CAMERA,
        HIDE,
        SHAPE,
    }

    sealed interface ZoomAnalysis {
        data object Idle : ZoomAnalysis

        data class Running(val progress: Float) : ZoomAnalysis

        data class Finished(val found: Int) : ZoomAnalysis

        data object Failed : ZoomAnalysis
    }

    /** Something said once: what Cap did on its own, with a way back, or what Undo took back. */
    sealed interface Note {
        /** What an edit begins with that the person didn't do. */
        data class Prepared(val zooms: Int, val endLeftOut: Boolean) : Note

        data class Undone(val change: StudioChange) : Note

        data class Redone(val change: StudioChange) : Note
    }

    val hideHints = HideHints()

    /** Also hides what an area's own thing was before it starts, where [hideHints] found it. */
    fun hideEarlier(id: String) {
        val found = hideHints.earlier[id] ?: return
        change(project.changingHidden(id) { it.startingEarlier(found) })
    }

    private val prepared = initial.leavingOutTheEnd()
    private val endLeftOut = prepared.clips != initial.clips

    var history by mutableStateOf(UndoHistory(prepared))
        private set

    private var draft: StudioProject? by mutableStateOf(null)

    val project: StudioProject
        get() = draft ?: history.current

    override val timeline: EditTimeline
        get() = (draft?.takeIf { isTrying } ?: history.current).timeline

    /** Whether the video plays with cuts that aren't made yet. */
    var isTrying by mutableStateOf(false)
        private set

    var tool by mutableStateOf<Tool?>(null)
        private set

    private var chosen: TimelineSelection by mutableStateOf(TimelineSelection.Nothing)

    val selection: TimelineSelection
        get() =
            when (val current = chosen) {
                is TimelineSelection.Clip ->
                    current.takeIf { it.index in displayedTimeline.clips.indices }
                is TimelineSelection.Zoom ->
                    current.takeIf { it.index in project.zoomSegments.indices }
                TimelineSelection.Camera -> current.takeIf { project.recording.camera != null }
                is TimelineSelection.Hidden -> current.takeIf { it.index in project.hidden.indices }
                else -> current
            } ?: TimelineSelection.Nothing

    val selectedZoom: Int?
        get() = (selection as? TimelineSelection.Zoom)?.index

    override val selectedClip: Int?
        get() = (selection as? TimelineSelection.Clip)?.index

    /** The stretch of the edit that play repeats while something with a length is selected. */
    val loop: EditRange?
        get() =
            when (val current = selection) {
                is TimelineSelection.Clip -> {
                    val start = timeline.outputStarts.getOrNull(current.index) ?: return null
                    val end =
                        timeline.outputStarts.getOrNull(current.index + 1)
                            ?: timeline.outputDuration
                    EditRange(start, end)
                }
                is TimelineSelection.Zoom ->
                    project.zoomSegments[current.index].let { EditRange(it.start, it.end) }
                else -> null
            }

    var note: Note? by mutableStateOf(null)
        private set

    var reframe: SocialAspect? by mutableStateOf(null)
        private set

    /** Zooms are drawn with motion blur in the export; the picture here shows them sharp. */
    var motionBlur by mutableStateOf(true)

    val shown: StudioProject
        get() = project.reframed(reframe)

    var analysis: ZoomAnalysis by mutableStateOf(ZoomAnalysis.Idle)
        private set

    override var outputTime by mutableDoubleStateOf(0.0)
        private set

    private var stopAt: Double? = null

    override var isPlaying by mutableStateOf(false)
        private set

    override var isTrimming by mutableStateOf(false)
        private set

    var isScrubbing by mutableStateOf(false)
        private set

    override var previewUnavailable by mutableStateOf(false)
        private set

    private var trimPreview: EditTimeline? by mutableStateOf(null)
    private var settling: Job? = null
    private var suggesting: Job? = null

    var playback: PreviewPlayback? = null
        set(value) {
            field = value
            value?.show(timeline, outputTime)
        }

    override val displayedTimeline: EditTimeline
        get() = trimPreview ?: timeline

    override val activeClip: Int?
        get() = selectedClip

    override val playheadSource: Double
        get() = displayedTimeline.sourceTime(outputTime)

    val zoom: StudioZoom by derivedStateOf { StudioLayout.zoom(project.zoomSegments, outputTime) }

    /** What was on screen when a zoom was picked, since picking one also moves the playhead. */
    var zoomBefore: StudioZoom? by mutableStateOf(null)

    val insets: InsetSpan? by derivedStateOf { project.insetsAt(outputTime) }

    val canUndo: Boolean
        get() = history.canUndo

    val canRedo: Boolean
        get() = history.canRedo

    /** What Undo would take back, or null when there is nothing to undo. */
    val undoChange: StudioChange?
        get() = history.previous?.let { StudioChange.between(it, history.current) }

    val redoChange: StudioChange?
        get() = history.next?.let { StudioChange.between(history.current, it) }

    val canSplit: Boolean by derivedStateOf { timeline.splitting(outputTime) != null }

    val canDelete: Boolean
        get() = selectedClip?.let { timeline.deleting(it) } != null

    fun choose(tool: Tool) {
        note = null
        if (tool == Tool.CAMERA) {
            select(TimelineSelection.Camera)
            return
        }
        chosen = TimelineSelection.Nothing
        this.tool = tool
    }

    fun closePanel() {
        stopTrying()
        tool = null
        if (chosen is TimelineSelection.Hidden || chosen is TimelineSelection.Caption)
            chosen = TimelineSelection.Nothing
    }

    /**
     * What is picked is brought under the playhead by the shortest way. A paused zoom is shown
     * where it is fully in, so the picture says what it does.
     */
    fun select(next: TimelineSelection) {
        stopTrying()
        zoomBefore = zoom.takeIf { next is TimelineSelection.Zoom }
        chosen = next
        when (next) {
            is TimelineSelection.Hidden -> tool = Tool.HIDE
            is TimelineSelection.Caption -> tool = Tool.CAPTIONS
            TimelineSelection.Nothing -> Unit
            else -> tool = null
        }
        val range = loop ?: return
        if (next is TimelineSelection.Zoom && !isPlaying) {
            val settled = range.start + minOf(range.duration / 2, StudioLayout.ZOOM_RAMP)
            if (outputTime < settled || outputTime > range.end - (settled - range.start))
                seek(settled)
        } else if (outputTime < range.start) seek(range.start)
        else if (outputTime > range.end)
            seek(if (isPlaying) range.start else maxOf(range.start, range.end - FRAME))
    }

    fun dismissNote() {
        note = null
    }

    fun undoNote() {
        when (val said = note) {
            is Note.Prepared -> {
                val own = project.zoomSegments.filterNot { it.suggested }
                val next = project.copy(zoomSegments = own)
                change(if (said.endLeftOut) next.bringingBackTheEnd() else next)
            }
            else -> Unit
        }
        note = null
    }

    fun change(next: StudioProject) {
        stopTrying()
        draft = null
        commit(next)
    }

    fun adjust(next: StudioProject) {
        stopTrying()
        draft = next
    }

    /** Fills in something that was worked out, in every step of the history rather than as one. */
    fun amend(change: (StudioProject) -> StudioProject) {
        history = history.mapping(change)
        draft = draft?.let(change)
        onChange(history.current)
    }

    fun showReframe(aspect: SocialAspect?) {
        reframe = aspect
    }

    fun changeShown(next: StudioProject) = change(project.editingReframe(reframe, next))

    fun adjustShown(next: StudioProject) = adjust(project.editingReframe(reframe, next))

    fun finishAdjusting() {
        if (isTrying) return
        val next = draft ?: return
        draft = null
        commit(next)
    }

    fun addZoom() {
        val next = project.addingZoom(outputTime) ?: return
        change(next)
        val added = next.zoomSegments.indexOfFirst { it.contains(outputTime) }
        if (added >= 0) select(TimelineSelection.Zoom(added))
    }

    fun suggestZooms(find: suspend (report: (Float) -> Unit) -> List<ZoomSegment>) =
        suggestZooms(find, opening = false)

    private fun suggestZooms(
        find: suspend (report: (Float) -> Unit) -> List<ZoomSegment>,
        opening: Boolean,
    ) {
        if (suggesting?.isActive == true) return
        analysis = ZoomAnalysis.Running(0f)
        suggesting = scope.launch {
            val found =
                try {
                    find { analysis = ZoomAnalysis.Running(it) }
                } catch (failure: CancellationException) {
                    analysis = ZoomAnalysis.Idle
                    throw failure
                } catch (_: IOException) {
                    analysis = ZoomAnalysis.Failed
                    if (opening) sayPrepared(0)
                    return@launch
                }
            val selected = selectedZoom?.let { project.zoomSegments.getOrNull(it) }
            if (opening) {
                history = history.mapping { it.suggestingZooms(found).copy(zoomsSuggested = true) }
                onChange(history.current)
            }
            draft = draft?.suggestingZooms(found)?.copy(zoomsSuggested = true)
            val next = history.current.suggestingZooms(found)
            if (next != history.current) commit(next)
            if (selected != null) {
                val index = project.zoomSegments.indexOf(selected)
                chosen =
                    if (index >= 0) TimelineSelection.Zoom(index) else TimelineSelection.Nothing
            }
            val added = next.zoomSegments.count { it.suggested }
            if (opening) sayPrepared(added)
            analysis = ZoomAnalysis.Finished(next.zoomSegments.count { it.suggested })
        }
    }

    private fun sayPrepared(zooms: Int) {
        if (zooms > 0 || endLeftOut) note = Note.Prepared(zooms, endLeftOut)
    }

    fun suggestZoomsOnOpen(find: suspend (report: (Float) -> Unit) -> List<ZoomSegment>) {
        if (!history.current.zoomsSuggested) suggestZooms(find, opening = true)
    }

    fun stopSuggesting() {
        suggesting?.cancel()
        analysis = ZoomAnalysis.Idle
    }

    fun deleteZoom() {
        val index = selectedZoom ?: return
        chosen = TimelineSelection.Nothing
        change(project.deletingZoom(index))
    }

    /** Moves or resizes a zoom while the finger is down; [finishAdjusting] makes it one step. */
    fun dragZoom(index: Int, start: Double, end: Double) {
        adjust(project.movingZoom(index, start, end))
    }

    fun adjustZoomAmount(amount: Double) {
        val index = selectedZoom ?: return
        adjust(project.replacingZoom(index, project.zoomSegments[index].copy(amount = amount)))
    }

    /** The clip a change of speed is for: the selected one, else the one under the playhead. */
    val speedClip: Int?
        get() = activeClip ?: timeline.locate(outputTime)?.index

    val clipSpeed: Double
        get() = speedClip?.let { timeline.clips[it].speed } ?: 1.0

    fun changeSpeed(speed: Double) {
        val index = speedClip ?: return
        changeKeepingMoment(project.changingSpeed(index, speed))
    }

    fun changeSpeedOfEveryClip(speed: Double) = changeKeepingMoment(project.changingSpeed(speed))

    /** The long pauses of the recording, in source seconds, once they are known. */
    var quietParts: List<EditRange> by mutableStateOf(emptyList())

    /** Plays the pauses [silences], in source seconds, fast instead of cutting them. */
    fun speedUpQuietParts(silences: List<EditRange>, speed: Double = Studio.QUIET_SPEED) {
        val next = project.speedingUpQuietParts(silences, speed)
        if (next.clips == project.clips) return
        chosen = TimelineSelection.Nothing
        changeKeepingMoment(next)
    }

    private fun changeKeepingMoment(next: StudioProject) {
        if (next == project) return
        val source = playheadSource
        edit(next.timeline, next.timeline.outputTime(source))
    }

    /** Plays across the cuts [ranges] would make, in source seconds, without making them. */
    fun tryCutting(ranges: List<EditRange>) {
        stopTrying()
        val next = project.cutting(ranges)
        if (next == project) return
        val previous = timeline
        draft = next
        isTrying = true
        playAcross(ranges, previous)
    }

    fun stopTrying() {
        if (!isTrying) return
        val previous = timeline
        val source = playheadSource
        isTrying = false
        draft = null
        stopAt = null
        if (isPlaying) {
            playback?.pause()
            isPlaying = false
        }
        show(timeline, previous, timeline.outputTime(source))
    }

    /** Cuts [ranges], in source seconds, and lets the join be heard straight away. */
    fun cut(ranges: List<EditRange>) {
        val next = history.current.cutting(ranges)
        if (next == history.current) return
        chosen = TimelineSelection.Nothing
        if (isTrying && draft == next) {
            isTrying = false
            draft = null
            keep(next)
            return
        }
        stopTrying()
        val previous = timeline
        val source = playheadSource
        draft = null
        keep(next)
        if (isPlaying) show(timeline, previous, timeline.outputTime(source))
        else playAcross(ranges, previous)
    }

    /** Brings back whatever was cut out of [ranges], in source seconds. */
    fun restore(ranges: List<EditRange>) {
        stopTrying()
        val next = ranges.fold(history.current, StudioProject::restoring)
        if (next == history.current) return
        val previous = timeline
        val source = if (isPlaying) playheadSource else ranges.minOf { it.start }
        chosen = TimelineSelection.Nothing
        draft = null
        keep(next)
        show(timeline, previous, timeline.outputTime(source))
    }

    private fun playAcross(ranges: List<EditRange>, previous: EditTimeline) {
        val first = timeline.outputTime(ranges.minOf { it.start })
        val last = timeline.outputTime(ranges.maxOf { it.end })
        show(timeline, previous, maxOf(0.0, first - HEARD_AROUND_A_CUT))
        if (previewUnavailable) return
        stopAt = last + HEARD_AROUND_A_CUT
        playback?.play()
        isPlaying = true
    }

    fun focusZoom(x: Double, y: Double) {
        val index = selectedZoom ?: return
        val zoom = project.zoomSegments.getOrNull(index) ?: return
        change(project.replacingZoom(index, zoom.copy(x = x, y = y)))
    }

    fun adjustZoom(x: Double, y: Double) {
        val index = selectedZoom ?: return
        val zoom = project.zoomSegments.getOrNull(index) ?: return
        adjust(project.replacingZoom(index, zoom.copy(x = x, y = y)))
    }

    override fun previewFailed() {
        isPlaying = false
        previewUnavailable = true
    }

    override fun previewShown() {
        previewUnavailable = false
    }

    override fun played(output: Double) {
        if (isScrubbing || isTrimming) return
        outputTime = output.coerceIn(0.0, timeline.outputDuration)
        stopAt?.let { if (outputTime >= it) pause() }
        if (stopAt == null) loop?.let { if (outputTime >= it.end) repeat(it) }
    }

    private fun repeat(range: EditRange) {
        if (!isPlaying) return
        seek(range.start)
        playback?.play()
    }

    override fun ended() {
        val tried = isTrying
        val range = loop
        if (range != null && stopAt == null && isPlaying) {
            repeat(range)
            return
        }
        pause()
        if (!tried) outputTime = timeline.outputDuration
    }

    override fun togglePlay() {
        if (isPlaying) {
            pause()
            return
        }
        stopAt = null
        val range = loop ?: EditRange(0.0, timeline.outputDuration)
        if (outputTime < range.start || outputTime >= range.end - END_SLACK) seek(range.start)
        playback?.play()
        isPlaying = true
    }

    fun pause() {
        stopTrying()
        stopAt = null
        playback?.pause()
        isPlaying = false
    }

    /** Moves by whole frames, from the frame that is showing. */
    fun step(frames: Int) {
        if (isPlaying) pause()
        seek(((outputTime / FRAME).roundToLong() + frames) * FRAME)
    }

    fun seek(output: Double) {
        outputTime = output.coerceIn(0.0, timeline.outputDuration)
        playback?.seek(outputTime, exact = true)
    }

    override fun seekSource(time: Double) = seek(timeline.outputTime(time))

    override fun select(index: Int?) {
        select(index?.let { TimelineSelection.Clip(it) } ?: TimelineSelection.Nothing)
    }

    /** Picks the clip in the hand without moving the playhead to it. */
    fun hold(clip: Int) {
        stopTrying()
        chosen = TimelineSelection.Clip(clip)
        tool = null
    }

    fun clearSelection() {
        chosen = TimelineSelection.Nothing
    }

    /** Shows another moment while a block is dragged. The playhead stays where it is. */
    fun peek(output: Double) {
        val shown = output.coerceIn(0.0, maxOf(0.0, timeline.outputDuration - FRAME))
        playback?.seek(shown, exact = false)
        settle { playback?.seek(shown, exact = true) }
    }

    fun endPeek() {
        settling?.cancel()
        playback?.seek(outputTime, exact = true)
    }

    override fun beginScrub() {
        isScrubbing = true
        if (isPlaying) pause()
    }

    override fun scrubSource(time: Double) = scrub(timeline.outputTime(time))

    fun scrub(output: Double) {
        outputTime = output.coerceIn(0.0, timeline.outputDuration)
        playback?.seek(outputTime, exact = false)
        settle { playback?.seek(outputTime, exact = true) }
    }

    override fun endScrub() {
        isScrubbing = false
        settling?.cancel()
        playback?.seek(outputTime, exact = true)
    }

    override fun beginTrim() {
        if (isPlaying) pause()
        settling?.cancel()
        isTrimming = true
        trimPreview = timeline
    }

    override fun trim(index: Int, edge: TrimEdge, source: Double) {
        val next =
            if (edge == TrimEdge.START) timeline.trimmingStart(index, source)
            else timeline.trimmingEnd(index, source)
        trimPreview = next
        val clip = next.clips[index]
        val shown = if (edge == TrimEdge.START) clip.start else maxOf(clip.start, clip.end - FRAME)
        playback?.seekSource(shown, exact = false)
        settle { playback?.seekSource(shown, exact = true) }
    }

    override fun endTrim(index: Int, edge: TrimEdge) {
        settling?.cancel()
        isTrimming = false
        val next = trimPreview
        trimPreview = null
        if (next == null || next == timeline || index !in next.clips.indices) {
            playback?.seek(outputTime, exact = true)
            return
        }
        val start = next.outputStarts[index]
        val resumeAt =
            if (edge == TrimEdge.START) start
            else start + next.clips[index].outputDuration - END_SLACK
        edit(next, resumeAt.coerceAtLeast(0.0))
    }

    fun split() {
        splitAt(outputTime)
    }

    /** Cuts the clip at [output] in two and picks the piece that starts there. */
    fun splitAt(output: Double): Boolean {
        val next = timeline.splitting(output) ?: return false
        edit(next, outputTime)
        chosen =
            next.locate(output)?.let { TimelineSelection.Clip(it.index) }
                ?: TimelineSelection.Nothing
        return true
    }

    fun moveClip(from: Int, to: Int) {
        val next = timeline.moving(from, to) ?: return
        edit(next, next.outputStarts[to])
        chosen = TimelineSelection.Clip(to)
    }

    fun deleteSelected() {
        val index = selectedClip ?: return
        val next = timeline.deleting(index) ?: return
        val resumeAt = timeline.outputStarts[index]
        chosen = TimelineSelection.Nothing
        edit(next, resumeAt)
    }

    fun undo() {
        val change = undoChange ?: return
        restore(history.undone() ?: return)
        note = Note.Undone(change)
    }

    fun redo() {
        val change = redoChange ?: return
        restore(history.redone() ?: return)
        note = Note.Redone(change)
    }

    fun close() {
        settling?.cancel()
        finishAdjusting()
        if (isPlaying) pause()
    }

    private fun edit(next: EditTimeline, seekTo: Double) {
        val previous = timeline
        draft = null
        note = null
        keep(history.current.editing(next))
        show(next, previous, seekTo)
    }

    private fun commit(next: StudioProject) {
        val previous = timeline
        keep(next)
        show(timeline, previous, outputTime)
    }

    private fun keep(next: StudioProject) {
        history = history.applying(next)
        onChange(next)
    }

    private fun restore(next: UndoHistory<StudioProject>) {
        stopTrying()
        val current = timeline
        val source = current.sourceTime(outputTime)
        draft = null
        history = next
        if (next.current.timeline.clips != current.clips && chosen is TimelineSelection.Clip) {
            chosen = TimelineSelection.Nothing
        }
        onChange(next.current)
        show(next.current.timeline, current, next.current.timeline.outputTime(source))
    }

    private fun show(next: EditTimeline, previous: EditTimeline, seekTo: Double) {
        outputTime = seekTo.coerceIn(0.0, next.outputDuration)
        if (next.playsSame(previous)) return
        playback?.show(next, outputTime)
        if (isPlaying) playback?.play()
    }

    private fun settle(seek: () -> Unit) {
        settling?.cancel()
        settling = scope.launch {
            delay(SETTLE_DELAY)
            seek()
        }
    }

    private companion object {
        const val END_SLACK = 0.05
        const val FRAME = 1.0 / 30
        const val HEARD_AROUND_A_CUT = 1.2
        val SETTLE_DELAY = 120.milliseconds
    }
}
