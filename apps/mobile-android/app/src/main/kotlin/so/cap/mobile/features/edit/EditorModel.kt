package so.cap.mobile.features.edit

import androidx.annotation.StringRes
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableDoubleStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import kotlin.math.abs
import kotlin.time.Duration.Companion.milliseconds
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import so.cap.kit.CapApi
import so.cap.kit.CapApiError
import so.cap.kit.CapApiException
import so.cap.kit.CapEditState
import so.cap.kit.CapId
import so.cap.kit.CutSeam
import so.cap.kit.EditHistory
import so.cap.kit.EditRange
import so.cap.kit.EditTimeline
import so.cap.kit.PlaybackKind
import so.cap.kit.SafeUrl
import so.cap.kit.TrimDrag
import so.cap.kit.TrimEdge
import so.cap.kit.bringingBack
import so.cap.kit.changesVideo
import so.cap.kit.endingAt
import so.cap.kit.losing
import so.cap.kit.seams
import so.cap.kit.startingAt
import so.cap.mobile.R

/** Cuts a Cap that is already uploaded. Nothing changes for anybody until [save]. */
class EditorModel(
    val capId: CapId,
    val title: String,
    state: CapEditState,
    private val api: CapApi,
    private val scope: CoroutineScope,
    source: String? = null,
    start: Double = 0.0,
    draft: EditTimeline? = null,
    length: Double? = null,
    private var comments: () -> List<Double> = { emptyList() },
    private var reactions: () -> List<Double> = { emptyList() },
    private val onAccepted: (EditSaves.Request, before: Double) -> Unit = { _, _ -> },
) : PreviewListener {
    enum class Leaving {
        Now,
        AskFirst,
        NotYet,
    }

    sealed interface Phase {
        data object Loading : Phase

        data object Ready : Phase

        data class Failed(val message: String) : Phase
    }

    sealed interface Selection {
        data class Part(val index: Int) : Selection

        data class Cut(val removed: EditRange) : Selection
    }

    /** What to do next, which is always something that can be done now. */
    enum class NextStep(@StringRes val message: Int) {
        Drag(R.string.remote_edit_step_drag),
        Cut(R.string.remote_edit_step_cut),
        Pick(R.string.remote_edit_step_pick),
        Remove(R.string.remote_edit_step_remove),
        PutBack(R.string.remote_edit_step_put_back),
        LetGo(R.string.remote_edit_step_let_go),
        DragOrSave(R.string.remote_edit_step_drag_or_save),
        CutOrSave(R.string.remote_edit_step_cut_or_save),
    }

    /** Why a save didn't go through. The cuts are still here after every one of them. */
    enum class Problem(@StringRes val message: Int) {
        Offline(R.string.remote_edit_offline),
        Busy(R.string.remote_edit_busy),
        Changed(R.string.remote_edit_changed),
        TooMany(R.string.remote_edit_too_many),
        NeedsPro(R.string.remote_edit_needs_pro),
        Gone(R.string.remote_edit_gone),
        Unreachable(R.string.remote_edit_unreachable),
    }

    var state: CapEditState by mutableStateOf(state)
        private set

    var phase: Phase by mutableStateOf(if (source == null) Phase.Loading else Phase.Ready)
        private set

    var source: String? by mutableStateOf(source)
        private set

    var history by
        mutableStateOf(
            EditHistory(EditTimeline(length ?: state.duration)).let { whole ->
                if (draft == null) whole else whole.applying(draft)
            }
        )
        private set

    val timeline: EditTimeline
        get() = history.timeline

    /** The trim under the finger, or null. */
    var trimPreview: EditTimeline? by mutableStateOf(null)
        private set

    val displayedTimeline: EditTimeline
        get() = trimPreview ?: timeline

    var outputTime by
        mutableDoubleStateOf(timeline.outputTime(start).coerceIn(0.0, timeline.outputDuration))
        private set

    /** Where the hand was in the version before this one. */
    var leftAt = outputTime
        private set

    var isPlaying by mutableStateOf(false)
        private set

    var isScrubbing by mutableStateOf(false)
        private set

    val isTrimming: Boolean
        get() = trimPreview != null

    var previewUnavailable by mutableStateOf(false)
        private set

    var selection: Selection? by mutableStateOf(null)
        private set

    var isSaving by mutableStateOf(false)
        private set

    var problem: Problem? by mutableStateOf(null)
        private set

    var outcome: EditorOutcome? by mutableStateOf(null)
        private set

    /** The part whose ends can be dragged. */
    val activePart: Int?
        get() =
            (selection as? Selection.Part)?.index?.takeIf { it in timeline.clips.indices }
                ?: if (timeline.clips.size == 1) 0 else null

    val seams: List<CutSeam> by derivedStateOf { displayedTimeline.seams }

    val hasChanges: Boolean by derivedStateOf { timeline.changesVideo }

    /** Comments that would lose their place in the video. */
    val lostComments: Int by derivedStateOf { timeline.losing(comments()) }

    val lostReactions: Int by derivedStateOf { timeline.losing(reactions()) }

    val nextStep: NextStep by derivedStateOf {
        when {
            isTrimming -> NextStep.LetGo
            selection is Selection.Cut -> NextStep.PutBack
            selection is Selection.Part -> NextStep.Remove
            timeline.clips.zipWithNext().any { (a, b) -> abs(b.start - a.end) < TOUCHING } ->
                NextStep.Pick
            hasChanges -> if (canSplit) NextStep.CutOrSave else NextStep.DragOrSave
            else -> if (canSplit) NextStep.Cut else NextStep.Drag
        }
    }

    val canUndo: Boolean
        get() = history.canUndo

    val canRedo: Boolean
        get() = history.canRedo

    val canStartHere: Boolean
        get() = timeline.startingAt(outputTime) != null

    val canEndHere: Boolean
        get() = timeline.endingAt(outputTime) != null

    val canSplit: Boolean
        get() = timeline.splitting(outputTime) != null

    val canRemove: Boolean
        get() = (selection as? Selection.Part)?.let { timeline.deleting(it.index) } != null

    var preview: PreviewPlayback? = null
        set(value) {
            field = value
            value?.show(timeline, outputTime)
        }

    private var settling: Job? = null
    private var loading: Job? = null
    private var drag: TrimDrag? = null
    private var grabbedAt = 0.0

    fun load(): Job {
        loading
            ?.takeIf { it.isActive }
            ?.let {
                return it
            }
        return scope.launch { performLoad() }.also { loading = it }
    }

    private suspend fun performLoad() {
        if (source == null) {
            phase = Phase.Loading
            val url =
                try {
                    sourceUrl()
                } catch (failure: CapApiException) {
                    phase = Phase.Failed(failure.error.description)
                    return
                }
            if (url == null) {
                phase = Phase.Failed(OPEN_FAILED)
                return
            }
            source = url
        }
        phase = Phase.Ready
    }

    private suspend fun sourceUrl(): String? {
        val playback = api.playback(capId)
        if (playback.kind == PlaybackKind.MP4) {
            SafeUrl.media(playback.url, api.environment)?.let {
                return it
            }
        }
        return SafeUrl.media(api.download(capId).url, api.environment)
    }

    /** Starts over on the video as it is now, after somebody else changed it. */
    fun startOver(): Job? {
        if (isSaving || loading?.isActive == true) return null
        return scope
            .launch {
                phase = Phase.Loading
                try {
                    val fresh = api.editState(capId)
                    if (fresh.status != CapEditState.Status.AVAILABLE) {
                        problem = fresh.status.problem
                        phase = Phase.Ready
                        return@launch
                    }
                    state = fresh
                } catch (failure: CapApiException) {
                    phase = Phase.Failed(failure.error.description)
                    return@launch
                }
                problem = null
                selection = null
                history = EditHistory(EditTimeline(state.duration))
                outputTime = 0.0
                source = null
                performLoad()
            }
            .also { loading = it }
    }

    override fun previewFailed() {
        isPlaying = false
        previewUnavailable = true
    }

    override fun previewShown() {
        previewUnavailable = false
    }

    override fun previewMeasured(length: Double) {
        if (abs(length - timeline.sourceDuration) < SAME_LENGTH) return
        trimPreview = null
        drag = null
        history = history.fitting(length)
        selection = selection?.takeIf(::isThere)
        outputTime = outputTime.coerceIn(0.0, timeline.outputDuration)
        leftAt = outputTime
        preview?.show(timeline, outputTime)
    }

    private fun isThere(selection: Selection): Boolean =
        when (selection) {
            is Selection.Part ->
                timeline.clips.size > 1 && selection.index in timeline.clips.indices
            is Selection.Cut -> seams.any { it.removed == selection.removed }
        }

    override fun played(output: Double) {
        if (isScrubbing || isTrimming || !isPlaying) return
        outputTime = output.coerceIn(0.0, timeline.outputDuration)
    }

    override fun ended() {
        isPlaying = false
        outputTime = timeline.outputDuration
        preview?.seek(outputTime, exact = true)
    }

    fun togglePlay() {
        if (isPlaying) {
            pause()
            return
        }
        if (outputTime >= timeline.outputDuration - END_SLACK) seek(0.0)
        preview?.play()
        isPlaying = true
    }

    private fun pause() {
        if (!isPlaying) return
        preview?.pause()
        isPlaying = false
    }

    fun seek(output: Double) {
        outputTime = output.coerceIn(0.0, timeline.outputDuration)
        preview?.seek(outputTime, exact = true)
    }

    /** Where the previous or next cut, split or end is, seen from the hand. */
    fun edge(forward: Boolean): Double? {
        val edges = timeline.outputStarts + timeline.outputDuration
        return if (forward) edges.firstOrNull { it > outputTime + END_SLACK }
        else edges.lastOrNull { it < outputTime - END_SLACK }
    }

    fun select(part: Int?) {
        selection =
            part
                ?.takeIf { timeline.clips.size > 1 && it in timeline.clips.indices }
                ?.let(Selection::Part)
                ?.takeIf { it != selection }
        if (!isPlaying) preview?.seek(outputTime, exact = true)
    }

    /** Shows the first frame of what was removed, so it can be recognised before it comes back. */
    fun select(cut: CutSeam) {
        if (selection == Selection.Cut(cut.removed)) {
            select(null)
            return
        }
        pause()
        selection = Selection.Cut(cut.removed)
        outputTime = cut.output.coerceIn(0.0, timeline.outputDuration)
        preview?.seekSource(cut.removed.start, exact = true)
    }

    fun beginScrub() {
        isScrubbing = true
        if (selection is Selection.Cut) selection = null
        pause()
    }

    fun scrub(output: Double) {
        outputTime = output.coerceIn(0.0, timeline.outputDuration)
        preview?.seek(outputTime, exact = false)
        settle { preview?.seek(outputTime, exact = true) }
    }

    fun endScrub() {
        isScrubbing = false
        settling?.cancel()
        preview?.seek(outputTime, exact = true)
    }

    fun beginTrim(part: Int, edge: TrimEdge, finger: Double) {
        pause()
        settling?.cancel()
        grabbedAt = outputTime
        drag = TrimDrag(timeline, part, edge, finger)
        trimPreview = timeline
        showEdge(timeline, part, edge)
    }

    /** [finger] is where the finger is on the axis the trim started on. */
    fun trim(finger: Double) {
        val drag = drag ?: return
        val next = drag.trimmed(drag.source(finger))
        if (next == trimPreview) return
        trimPreview = next
        outputTime = grabbedAt + drag.shift(next)
        showEdge(next, drag.clip, drag.edge)
    }

    private fun showEdge(timeline: EditTimeline, part: Int, edge: TrimEdge) {
        val clip = timeline.clips[part]
        val shown = if (edge == TrimEdge.START) clip.start else maxOf(clip.start, clip.end - FRAME)
        preview?.seekSource(shown, exact = false)
        settle { preview?.seekSource(shown, exact = true) }
    }

    fun endTrim() {
        settling?.cancel()
        val next = trimPreview
        drag = null
        trimPreview = null
        if (next == null || next == timeline) {
            seek(grabbedAt)
            return
        }
        apply(next, outputTime)
    }

    /** One end moved without a finger, by a screen reader or a keyboard. */
    fun trimTo(part: Int, edge: TrimEdge, source: Double) {
        if (isTrimming || part !in timeline.clips.indices) return
        val next =
            if (edge == TrimEdge.START) timeline.trimmingStart(part, source)
            else timeline.trimmingEnd(part, source)
        if (next != timeline) apply(next, next.outputTime(timeline.sourceTime(outputTime)))
    }

    private fun apply(next: EditTimeline, seekTo: Double) {
        val previous = timeline
        history = history.applying(next)
        if (problem != Problem.Changed) problem = null
        show(next, previous, seekTo)
    }

    fun startHere() {
        val next = timeline.startingAt(outputTime) ?: return
        selection = null
        apply(next, 0.0)
    }

    fun endHere() {
        val next = timeline.endingAt(outputTime) ?: return
        selection = null
        apply(next, next.outputDuration)
    }

    /** A second split picks out the part between the two, which is what people split for. */
    fun split() {
        val next = timeline.splitting(outputTime) ?: return
        val left = next.outputStarts.indexOfLast { it < outputTime - END_SLACK }
        val between = left > 0 && abs(next.clips[left].start - next.clips[left - 1].end) < TOUCHING
        apply(next, outputTime)
        selection = if (between) Selection.Part(left) else null
    }

    fun removeSelected() {
        val part = (selection as? Selection.Part)?.index ?: return
        val next = timeline.deleting(part) ?: return
        val source = timeline.sourceTime(outputTime)
        selection = null
        apply(next, next.outputTime(source))
    }

    fun bringBack() {
        val removed = (selection as? Selection.Cut)?.removed ?: return
        val next = timeline.bringingBack(removed)
        selection = null
        apply(next, next.outputTime(removed.start))
    }

    fun undo() {
        restore(history.undone() ?: return)
    }

    fun redo() {
        restore(history.redone() ?: return)
    }

    private fun restore(next: EditHistory) {
        val current = timeline
        val source = current.sourceTime(outputTime)
        history = next
        selection = null
        show(next.timeline, current, next.timeline.outputTime(source))
    }

    private fun show(next: EditTimeline, previous: EditTimeline, seekTo: Double) {
        leftAt = outputTime
        outputTime = seekTo.coerceIn(0.0, next.outputDuration)
        if (next.playsSame(previous)) {
            if (!isPlaying) preview?.seek(outputTime, exact = true)
            return
        }
        preview?.show(next, outputTime)
        if (isPlaying) preview?.play()
    }

    private fun settle(seek: () -> Unit) {
        settling?.cancel()
        settling = scope.launch {
            delay(SETTLE_DELAY)
            seek()
        }
    }

    fun leaving(): Leaving =
        when {
            isSaving -> Leaving.NotYet
            hasChanges -> Leaving.AskFirst
            else -> Leaving.Now
        }

    fun save(): Job? {
        if (!hasChanges || isSaving) return null
        val kept = timeline
        return send(EditorOutcome.Saved, EditSaves.Request.Cut(kept)) {
            val now = api.editState(capId)
            val blocked =
                now.status.problem
                    ?: Problem.Changed.takeIf {
                        now.hasEdits != state.hasEdits || abs(now.duration - state.duration) > DRIFT
                    }
            if (blocked == null) api.saveEdit(capId, kept)
            blocked
        }
    }

    fun restoreOriginal(): Job? {
        if (isSaving) return null
        return send(EditorOutcome.Restored, EditSaves.Request.Restore) {
            api.restoreOriginal(capId)
            null
        }
    }

    fun takeOutcome(): EditorOutcome? = outcome.also { outcome = null }

    private fun send(
        done: EditorOutcome,
        sent: EditSaves.Request,
        request: suspend () -> Problem?,
    ): Job {
        pause()
        isSaving = true
        problem = null
        return scope.launch {
            try {
                problem = request()
                if (problem == null) {
                    holdComments()
                    onAccepted(sent, state.duration)
                    outcome = done
                }
            } catch (failure: CapApiException) {
                problem = failure.error.problem
            }
            if (problem != null) isSaving = false
        }
    }

    /** Once the edit is accepted the server moves them, and this screen still says what it did. */
    private fun holdComments() {
        val before = comments()
        val reacted = reactions()
        comments = { before }
        reactions = { reacted }
    }

    fun close() {
        settling?.cancel()
        loading?.cancel()
        pause()
    }

    private val CapEditState.Status.problem: Problem?
        get() =
            when (this) {
                CapEditState.Status.AVAILABLE -> null
                CapEditState.Status.PRO_REQUIRED -> Problem.NeedsPro
                CapEditState.Status.BUSY -> Problem.Busy
                CapEditState.Status.NOT_EDITABLE -> Problem.Gone
            }

    private val CapApiError.problem: Problem
        get() =
            when (this) {
                CapApiError.Offline -> Problem.Offline
                CapApiError.Conflict -> Problem.Busy
                CapApiError.RateLimited -> Problem.TooMany
                CapApiError.Forbidden -> Problem.NeedsPro
                CapApiError.NotFound,
                CapApiError.BadRequest -> Problem.Gone
                else -> Problem.Unreachable
            }

    companion object {
        const val OPEN_FAILED = "Cap couldn't open this video for editing. Try again."
        private const val END_SLACK = 0.05
        private const val TOUCHING = 1e-6
        private const val FRAME = 1.0 / 30
        private const val DRIFT = 0.05
        private const val SAME_LENGTH = 0.02
        private val SETTLE_DELAY = 120.milliseconds
    }
}
