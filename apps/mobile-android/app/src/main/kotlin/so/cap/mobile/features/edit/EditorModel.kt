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
import so.cap.kit.CapApiException
import so.cap.kit.CapEditState
import so.cap.kit.CapId
import so.cap.kit.EditTimeline
import so.cap.kit.PlaybackKind
import so.cap.kit.SafeUrl

class EditorModel(
    val capId: CapId,
    val title: String,
    val state: CapEditState,
    private val api: CapApi,
    private val scope: CoroutineScope,
) {
    sealed interface Phase {
        data object Loading : Phase

        data object Ready : Phase

        data class Failed(val message: String) : Phase
    }

    var phase: Phase by mutableStateOf(Phase.Loading)
        private set

    var source: String? by mutableStateOf(null)
        private set

    var timeline by mutableStateOf(EditTimeline(state.duration))
        private set

    var outputTime by mutableDoubleStateOf(0.0)
        private set

    var isPlaying by mutableStateOf(false)
        private set

    var selectedClip: Int? by mutableStateOf(null)

    var isScrubbing by mutableStateOf(false)
        private set

    private var settling: Job? = null

    val displayedTimeline: EditTimeline
        get() = timeline

    val activeClip: Int?
        get() {
            selectedClip
                ?.takeIf { it in timeline.clips.indices }
                ?.let {
                    return it
                }
            return if (timeline.clips.size == 1) 0 else null
        }

    val playheadSource: Double
        get() = displayedTimeline.sourceTime(outputTime)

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

    fun previewFailed() {
        isPlaying = false
        phase = Phase.Failed(PREVIEW_FAILED)
    }

    fun played(output: Double) {
        if (isScrubbing) return
        outputTime = output.coerceIn(0.0, timeline.outputDuration)
    }

    fun ended() {
        isPlaying = false
        outputTime = timeline.outputDuration
    }

    fun togglePlay() {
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

    fun seekSource(time: Double) = seek(timeline.outputTime(time))

    fun select(index: Int?) {
        selectedClip = if (selectedClip == index) null else index
    }

    fun beginScrub() {
        isScrubbing = true
        if (!isPlaying) return
        preview?.pause()
        isPlaying = false
    }

    fun scrubSource(time: Double) {
        outputTime = timeline.outputTime(time).coerceIn(0.0, timeline.outputDuration)
        preview?.seek(outputTime, exact = false)
        settle { preview?.seek(outputTime, exact = true) }
    }

    fun endScrub() {
        isScrubbing = false
        settling?.cancel()
        preview?.seek(outputTime, exact = true)
    }

    private fun settle(seek: () -> Unit) {
        settling?.cancel()
        settling = scope.launch {
            delay(SETTLE_DELAY)
            seek()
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
        const val PREVIEW_FAILED = "Cap couldn't load the preview for this edit. Try again."
        private const val END_SLACK = 0.05
        private val SETTLE_DELAY = 120.milliseconds
    }
}
