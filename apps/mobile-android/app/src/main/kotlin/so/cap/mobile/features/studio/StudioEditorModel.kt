package so.cap.mobile.features.studio

import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableDoubleStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import java.io.IOException
import kotlin.coroutines.cancellation.CancellationException
import kotlin.time.Duration.Companion.milliseconds
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import so.cap.kit.Cut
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
        CAMERA,
        ZOOM,
        FRAME,
        REFRAME,
        CAPTIONS,
        CLEANUP,
    }

    sealed interface ZoomAnalysis {
        data object Idle : ZoomAnalysis

        data class Running(val progress: Float) : ZoomAnalysis

        data class Finished(val found: Int) : ZoomAnalysis

        data object Failed : ZoomAnalysis
    }

    var history by mutableStateOf(UndoHistory(initial))
        private set

    private var draft: StudioProject? by mutableStateOf(null)

    val project: StudioProject
        get() = draft ?: history.current

    override val timeline: EditTimeline
        get() = history.current.timeline

    var tool by mutableStateOf<Tool?>(null)
        private set

    var selection: TimelineSelection by mutableStateOf(TimelineSelection.Nothing)
        private set

    val selectedZoom: Int?
        get() = (selection as? TimelineSelection.Zoom)?.index

    var reframe: SocialAspect? by mutableStateOf(null)
        private set

    var exportAll by mutableStateOf(false)
        private set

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

    override val selectedClip: Int?
        get() = (selection as? TimelineSelection.Clip)?.index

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
        get() = selectedClip?.takeIf { it in timeline.clips.indices }

    override val playheadSource: Double
        get() = displayedTimeline.sourceTime(outputTime)

    val zoom: StudioZoom by derivedStateOf { StudioLayout.zoom(project.zoomSegments, outputTime) }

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
        if (isPlaying) pause()
        this.tool = tool
        if (selection.tool != tool) selection = TimelineSelection.Nothing
    }

    fun closePanel() {
        tool = null
        selection = TimelineSelection.Nothing
    }

    /** Picks something on the timeline. A panel that is about something else closes. */
    fun select(next: TimelineSelection) {
        if (isPlaying) pause()
        val opened = tool
        when {
            next == TimelineSelection.Nothing -> if (opened == selection.tool) tool = null
            next == TimelineSelection.Camera || next is TimelineSelection.Caption ->
                tool = next.tool
            opened != null && opened != next.tool -> tool = null
        }
        selection = next
    }

    private val TimelineSelection.tool: Tool?
        get() =
            when (this) {
                is TimelineSelection.Zoom -> Tool.ZOOM
                TimelineSelection.Camera -> Tool.CAMERA
                is TimelineSelection.Caption -> Tool.CAPTIONS
                TimelineSelection.Nothing,
                is TimelineSelection.Clip,
                is TimelineSelection.Hidden -> null
            }

    private fun pickZoom(index: Int?) {
        if (index != null) selection = TimelineSelection.Zoom(index)
        else if (selection is TimelineSelection.Zoom) selection = TimelineSelection.Nothing
    }

    fun change(next: StudioProject) {
        draft = null
        commit(next)
    }

    fun adjust(next: StudioProject) {
        draft = next
    }

    fun showReframe(aspect: SocialAspect?) {
        reframe = aspect
    }

    fun exportAll(next: Boolean) {
        exportAll = next
    }

    fun changeShown(next: StudioProject) = change(project.editingReframe(reframe, next))

    fun adjustShown(next: StudioProject) = adjust(project.editingReframe(reframe, next))

    fun finishAdjusting() {
        val next = draft ?: return
        draft = null
        commit(next)
    }

    fun addZoom() {
        val next = project.addingZoom(outputTime) ?: return
        change(next)
        pickZoom(next.zoomSegments.indexOfFirst { it.contains(outputTime) }.takeIf { it >= 0 })
    }

    fun selectZoom(index: Int?) {
        pickZoom(index?.takeIf { it in project.zoomSegments.indices })
        val zoom = selectedZoom?.let { project.zoomSegments[it] } ?: return
        if (!zoom.contains(outputTime))
            seek(zoom.start + minOf(zoom.duration / 2, StudioLayout.ZOOM_RAMP))
    }

    fun suggestZooms(find: suspend (report: (Float) -> Unit) -> List<ZoomSegment>) {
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
                    return@launch
                }
            val selected = selectedZoom?.let { project.zoomSegments.getOrNull(it) }
            val first = !history.current.zoomsSuggested
            if (first) history = history.mapping { it.copy(zoomsSuggested = true) }
            draft = draft?.copy(zoomsSuggested = true)?.suggestingZooms(found)
            val next = history.current.suggestingZooms(found)
            if (next != history.current) commit(next) else if (first) onChange(history.current)
            if (selected != null)
                pickZoom(project.zoomSegments.indexOf(selected).takeIf { it >= 0 })
            analysis = ZoomAnalysis.Finished(next.zoomSegments.count { it.suggested })
        }
    }

    fun suggestZoomsOnOpen(find: suspend (report: (Float) -> Unit) -> List<ZoomSegment>) {
        if (!history.current.zoomsSuggested) suggestZooms(find)
    }

    fun stopSuggesting() {
        suggesting?.cancel()
        analysis = ZoomAnalysis.Idle
    }

    fun keepZoom() {
        val index = selectedZoom ?: return
        change(project.keepingZoom(index))
    }

    fun keepAllZooms() {
        if (project.zoomSegments.none { it.suggested }) return
        change(project.copy(zoomSegments = project.zoomSegments.map { it.copy(suggested = false) }))
    }

    fun deleteZoom() {
        val index = selectedZoom ?: return
        pickZoom(null)
        change(project.deletingZoom(index))
    }

    /** Moves or resizes a zoom while the finger is down; [finishAdjusting] makes it one step. */
    fun dragZoom(index: Int, start: Double, end: Double) {
        adjust(project.movingZoom(index, start, end))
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

    /** Plays the pauses [silences], in source seconds, fast instead of cutting them. */
    fun speedUpQuietParts(silences: List<EditRange>, speed: Double = Studio.QUIET_SPEED) {
        val next = project.speedingUpQuietParts(silences, speed)
        if (next.clips == project.clips) return
        clearSelection()
        changeKeepingMoment(next)
    }

    private fun changeKeepingMoment(next: StudioProject) {
        if (next == project) return
        val source = playheadSource
        pickZoom(null)
        edit(next.timeline, next.timeline.outputTime(source))
    }

    fun applyCuts(cuts: List<Cut>) {
        val next = project.cutting(cuts.map { it.range })
        if (next == project) return
        selection = TimelineSelection.Nothing
        change(next)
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
    }

    override fun ended() {
        pause()
        outputTime = timeline.outputDuration
    }

    override fun togglePlay() {
        if (isPlaying) {
            pause()
            return
        }
        stopAt = null
        if (outputTime >= timeline.outputDuration - END_SLACK) seek(0.0)
        playback?.play()
        isPlaying = true
    }

    fun pause() {
        stopAt = null
        playback?.pause()
        isPlaying = false
    }

    fun playSource(start: Double, end: Double) {
        seekSource(start)
        stopAt = timeline.outputTime(end)
        playback?.play()
        isPlaying = true
    }

    fun seek(output: Double) {
        outputTime = output.coerceIn(0.0, timeline.outputDuration)
        playback?.seek(outputTime, exact = true)
    }

    override fun seekSource(time: Double) = seek(timeline.outputTime(time))

    override fun select(index: Int?) {
        selection =
            index?.takeIf { it in timeline.clips.indices }?.let(TimelineSelection::Clip)
                ?: TimelineSelection.Nothing
    }

    fun clearSelection() {
        selection = TimelineSelection.Nothing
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
        select(next.locate(output)?.index)
        return true
    }

    fun moveClip(from: Int, to: Int) {
        val next = timeline.moving(from, to) ?: return
        selection = TimelineSelection.Clip(to)
        edit(next, next.outputStarts[to])
    }

    fun deleteSelected() {
        val index = selectedClip ?: return
        val next = timeline.deleting(index) ?: return
        val resumeAt = timeline.outputStarts[index]
        selection = TimelineSelection.Nothing
        edit(next, resumeAt)
    }

    fun undo() {
        restore(history.undone() ?: return)
    }

    fun redo() {
        restore(history.redone() ?: return)
    }

    fun close() {
        settling?.cancel()
        finishAdjusting()
        if (isPlaying) pause()
    }

    private fun edit(next: EditTimeline, seekTo: Double) {
        val previous = timeline
        draft = null
        history = history.applying(history.current.editing(next))
        onChange(history.current)
        show(next, previous, seekTo)
    }

    private fun commit(next: StudioProject) {
        val previous = timeline
        history = history.applying(next)
        onChange(history.current)
        show(timeline, previous, outputTime)
    }

    private fun restore(next: UndoHistory<StudioProject>) {
        val current = timeline
        val source = current.sourceTime(outputTime)
        draft = null
        history = next
        val zoom = selectedZoom
        if (zoom == null || zoom !in next.current.zoomSegments.indices)
            selection = TimelineSelection.Nothing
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
        val SETTLE_DELAY = 120.milliseconds
    }
}
