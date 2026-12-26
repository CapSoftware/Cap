package so.cap.mobile.features.edit

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableDoubleStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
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
import so.cap.kit.EditHistory
import so.cap.kit.EditTimeline
import so.cap.kit.PlaybackKind
import so.cap.kit.SafeUrl
import so.cap.kit.TrimEdge
import so.cap.mobile.features.cap.EDITING_BUSY

class EditorModel(
    val capId: CapId,
    val title: String,
    val state: CapEditState,
    private val api: CapApi,
    private val scope: CoroutineScope,
) : TimelineEditing, PreviewListener {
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

    var phase: Phase by mutableStateOf(Phase.Loading)
        private set

    var source: String? by mutableStateOf(null)
        private set

    var history by mutableStateOf(EditHistory(EditTimeline(state.duration)))
        private set

    override val timeline: EditTimeline
        get() = history.timeline

    override var outputTime by mutableDoubleStateOf(0.0)
        private set

    override var isPlaying by mutableStateOf(false)
        private set

    override var previewUnavailable by mutableStateOf(false)
        private set

    override var selectedClip: Int? by mutableStateOf(null)

    var isSaving by mutableStateOf(false)
        private set

    var errorMessage: String? by mutableStateOf(null)

    var outcome: EditorOutcome? by mutableStateOf(null)
        private set

    var isScrubbing by mutableStateOf(false)
        private set

    override var isTrimming by mutableStateOf(false)
        private set

    var showsSource by mutableStateOf(false)
        private set

    var trimPreview: EditTimeline? by mutableStateOf(null)
        private set

    private var settling: Job? = null

    override val displayedTimeline: EditTimeline
        get() = trimPreview ?: timeline

    override val activeClip: Int?
        get() {
            selectedClip
                ?.takeIf { it in timeline.clips.indices }
                ?.let {
                    return it
                }
            return if (timeline.clips.size == 1) 0 else null
        }

    override val playheadSource: Double
        get() = displayedTimeline.sourceTime(outputTime)

    val canUndo: Boolean
        get() = history.canUndo

    val canRedo: Boolean
        get() = history.canRedo

    val hasChanges: Boolean
        get() = !timeline.isUnchanged

    val canSplit: Boolean
        get() = timeline.splitting(outputTime) != null

    val canDelete: Boolean
        get() = selectedClip?.let { timeline.deleting(it) } != null

    var preview: EditorPreview? = null
        set(value) {
            field = value
            value?.show(timeline, outputTime)
        }

    private var loading: Job? = null

    fun load(): Job {
        loading
            ?.takeIf { it.isActive }
            ?.let {
                return it
            }
        return scope.launch { performLoad() }.also { loading = it }
    }

    private suspend fun performLoad() {
        phase = Phase.Loading
        if (source == null) {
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
        } else {
            preview?.show(timeline, outputTime)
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

    override fun previewFailed() {
        isPlaying = false
        previewUnavailable = true
    }

    override fun previewShown() {
        previewUnavailable = false
        if (!isTrimming) showsSource = false
    }

    override fun played(output: Double) {
        if (isScrubbing || isTrimming) return
        outputTime = output.coerceIn(0.0, timeline.outputDuration)
    }

    override fun ended() {
        isPlaying = false
        outputTime = timeline.outputDuration
    }

    override fun togglePlay() {
        if (isPlaying) {
            preview?.pause()
            isPlaying = false
            return
        }
        if (outputTime >= timeline.outputDuration - END_SLACK) seek(0.0)
        preview?.play()
        isPlaying = true
    }

    fun seek(output: Double) {
        outputTime = output.coerceIn(0.0, timeline.outputDuration)
        preview?.seek(outputTime, exact = true)
    }

    override fun seekSource(time: Double) = seek(timeline.outputTime(time))

    override fun select(index: Int?) {
        selectedClip = if (selectedClip == index) null else index
    }

    override fun beginScrub() {
        isScrubbing = true
        if (!isPlaying) return
        preview?.pause()
        isPlaying = false
    }

    override fun scrubSource(time: Double) {
        outputTime = timeline.outputTime(time).coerceIn(0.0, timeline.outputDuration)
        preview?.seek(outputTime, exact = false)
        settle { preview?.seek(outputTime, exact = true) }
    }

    override fun endScrub() {
        isScrubbing = false
        settling?.cancel()
        preview?.seek(outputTime, exact = true)
    }

    override fun beginTrim() {
        if (isPlaying) {
            preview?.pause()
            isPlaying = false
        }
        settling?.cancel()
        isTrimming = true
        showsSource = preview != null
        trimPreview = timeline
    }

    override fun trim(index: Int, edge: TrimEdge, source: Double) {
        val next =
            if (edge == TrimEdge.START) timeline.trimmingStart(index, source)
            else timeline.trimmingEnd(index, source)
        trimPreview = next
        val clip = next.clips[index]
        val shown = if (edge == TrimEdge.START) clip.start else maxOf(clip.start, clip.end - FRAME)
        preview?.seekSource(shown, exact = false)
        settle { preview?.seekSource(shown, exact = true) }
    }

    override fun endTrim(index: Int, edge: TrimEdge) {
        settling?.cancel()
        isTrimming = false
        val next = trimPreview
        trimPreview = null
        if (next == null || next == timeline || index !in next.clips.indices) {
            showsSource = false
            return
        }
        val start = next.outputStarts[index]
        val resumeAt =
            if (edge == TrimEdge.START) start else start + next.clips[index].duration - END_SLACK
        apply(next, resumeAt.coerceAtLeast(0.0))
    }

    private fun apply(next: EditTimeline, seekTo: Double) {
        val previous = timeline
        history = history.applying(next)
        show(next, previous, seekTo)
    }

    fun split() {
        val next = timeline.splitting(outputTime) ?: return
        selectedClip = null
        apply(next, outputTime)
    }

    fun deleteSelected() {
        val index = selectedClip ?: return
        val next = timeline.deleting(index) ?: return
        val resumeAt = timeline.outputStarts[index]
        selectedClip = null
        apply(next, resumeAt)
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
        selectedClip = null
        show(next.timeline, current, next.timeline.outputTime(source))
    }

    private fun show(next: EditTimeline, previous: EditTimeline, seekTo: Double) {
        outputTime = seekTo.coerceIn(0.0, next.outputDuration)
        if (next.playsSame(previous)) {
            showsSource = false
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
        return send(EditorOutcome.Saved) { api.saveEdit(capId, kept) }
    }

    fun restoreOriginal(): Job? {
        if (isSaving) return null
        return send(EditorOutcome.Restored) { api.restoreOriginal(capId) }
    }

    fun takeOutcome(): EditorOutcome? = outcome.also { outcome = null }

    private fun send(done: EditorOutcome, request: suspend () -> Unit): Job {
        isSaving = true
        return scope.launch {
            try {
                request()
                outcome = done
            } catch (failure: CapApiException) {
                errorMessage =
                    if (failure.error == CapApiError.Conflict) EDITING_BUSY
                    else failure.error.description
            } finally {
                isSaving = false
            }
        }
    }

    fun close() {
        settling?.cancel()
        loading?.cancel()
        preview?.pause()
        isPlaying = false
    }

    companion object {
        const val OPEN_FAILED = "Cap couldn't open this video for editing. Try again."
        private const val END_SLACK = 0.05
        private const val FRAME = 1.0 / 30
        private val SETTLE_DELAY = 120.milliseconds
    }
}
