package so.cap.mobile.features.cap

import androidx.annotation.StringRes
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import java.io.IOException
import kotlin.time.Duration.Companion.seconds
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import okhttp3.OkHttpClient
import so.cap.kit.CapAccessStatus
import so.cap.kit.CapApi
import so.cap.kit.CapApiError
import so.cap.kit.CapApiException
import so.cap.kit.CapDetail
import so.cap.kit.CapId
import so.cap.kit.PlaybackKind
import so.cap.kit.SafeUrl
import so.cap.kit.ShareTarget
import so.cap.kit.TranscriptCue
import so.cap.kit.TranscriptionStatus
import so.cap.kit.WebVtt
import so.cap.mobile.R
import so.cap.mobile.app.SessionModel
import so.cap.mobile.app.text

class CapDetailModel(
    val target: ShareTarget,
    private val api: CapApi,
    private val media: OkHttpClient,
    private val session: SessionModel,
    private val scope: CoroutineScope,
) {
    sealed interface Content {
        data object Loading : Content

        data class Loaded(val detail: CapDetail) : Content

        data object Locked : Content

        data object Restricted : Content

        data class Unavailable(val error: CapApiError) : Content
    }

    sealed interface Transcript {
        data object Idle : Transcript

        data object Loading : Transcript

        data class Loaded(val cues: List<TranscriptCue>) : Transcript

        data class Unavailable(@StringRes val message: Int) : Transcript
    }

    val id: CapId
        get() = target.id

    var content: Content by mutableStateOf(Content.Loading)
        private set

    var mediaUrl: String? by mutableStateOf(null)
        private set

    var mediaKind by mutableStateOf(PlaybackKind.MP4)
        private set

    var playbackAttempt by mutableIntStateOf(0)
        private set

    var playbackFailed by mutableStateOf(false)
        private set

    var transcript: Transcript by mutableStateOf(Transcript.Idle)
        private set

    var isUnlocking by mutableStateOf(false)
        private set

    var unlockError: CapApiError? by mutableStateOf(null)
        private set

    internal var poll: Job? = null
        private set

    private var trackedView = false
    private var hasPlayback = false
    private var transcriptUrl: String? = null
    private var loading: Job? = null

    val detail: CapDetail?
        get() = (content as? Content.Loaded)?.detail

    val isOwner: Boolean
        get() = detail?.cap?.isOwned(session.credentials.userId) == true

    val captions: List<TranscriptCue>?
        get() {
            if (detail?.viewer?.settings?.disableCaptions != false) return null
            return (transcript as? Transcript.Loaded)?.cues
        }

    fun load(): Job {
        loading
            ?.takeIf { it.isActive }
            ?.let {
                return it
            }
        return scope.launch { performLoad() }.also { loading = it }
    }

    private suspend fun performLoad() {
        if (content is Content.Loaded) return
        content = Content.Loading
        val fresh =
            try {
                api.cap(id)
            } catch (failure: CapApiException) {
                content =
                    if (failure.error == CapApiError.Forbidden) accessContent()
                    else Content.Unavailable(failure.error)
                return
            }
        apply(fresh)
        attachPlaybackIfNeeded(fresh)
    }

    private suspend fun accessContent(): Content {
        val status =
            try {
                api.capAccess(id)
            } catch (_: CapApiException) {
                null
            }
        return if (status == CapAccessStatus.PASSWORD_REQUIRED) Content.Locked
        else Content.Restricted
    }

    private fun apply(fresh: CapDetail) {
        show(fresh)
        startPollingIfNeeded(fresh)
    }

    private fun show(fresh: CapDetail) {
        content = Content.Loaded(fresh)
        if (fresh.cap.isOwned(session.credentials.userId)) session.capChanged(fresh.cap)
    }

    private fun startPollingIfNeeded(initial: CapDetail) {
        if (!initial.isWaiting) {
            poll?.cancel()
            poll = null
            return
        }
        if (poll != null) return
        poll =
            scope.launch(start = CoroutineStart.UNDISPATCHED) {
                var wait = POLL_FIRST
                repeat(POLL_ATTEMPTS) {
                    delay(wait)
                    wait = (wait * 2).coerceAtMost(POLL_LONGEST)
                    val fresh =
                        try {
                            api.cap(id)
                        } catch (_: CapApiException) {
                            return@repeat
                        }
                    val attached = mediaUrl != null
                    val statusChanged = fresh.transcriptionStatus != detail?.transcriptionStatus
                    show(fresh)
                    attachPlaybackIfNeeded(fresh)
                    if (
                        transcript is Transcript.Unavailable &&
                            (statusChanged ||
                                fresh.transcriptionStatus == TranscriptionStatus.COMPLETE)
                    ) {
                        refreshTranscript(fresh, attached)
                    }
                    if (!fresh.isWaiting) {
                        poll = null
                        return@launch
                    }
                }
                poll = null
            }
    }

    private val CapDetail.isWaiting: Boolean
        get() =
            cap.isProcessing ||
                transcriptionStatus == TranscriptionStatus.PROCESSING ||
                viewer.isGeneratingAi

    private suspend fun attachPlaybackIfNeeded(detail: CapDetail) {
        if (mediaUrl != null || detail.viewer.isScreenshot || detail.viewer.overShareLimit) return
        try {
            val playback = api.playback(id)
            hasPlayback = true
            transcriptUrl = playback.transcriptUrl
            val url = SafeUrl.media(playback.url, api.environment)
            if (url == null) {
                playbackFailed = true
            } else {
                mediaKind = playback.kind
                mediaUrl = url
                playbackFailed = false
                playbackAttempt += 1
            }
        } catch (_: CapApiException) {
            playbackFailed = !detail.cap.isProcessing
        }
        loadTranscriptIfNeeded()
    }

    suspend fun loadTranscriptIfNeeded() {
        val detail = detail
        if (transcript != Transcript.Idle || detail == null) return
        when (detail.transcriptionStatus) {
            TranscriptionStatus.PROCESSING ->
                transcript = Transcript.Unavailable(R.string.transcript_processing)
            TranscriptionStatus.NO_AUDIO ->
                transcript = Transcript.Unavailable(R.string.transcript_no_audio)
            TranscriptionStatus.ERROR ->
                transcript = Transcript.Unavailable(R.string.transcript_error)
            TranscriptionStatus.SKIPPED,
            TranscriptionStatus.COMPLETE,
            null -> {}
        }
        if (transcript != Transcript.Idle) return
        val url = SafeUrl.media(transcriptUrl, api.environment)
        if (url == null) {
            if (playbackFailed) {
                transcript = Transcript.Unavailable(R.string.transcript_failed)
            } else if (hasPlayback || detail.viewer.isScreenshot) {
                transcript = Transcript.Unavailable(R.string.transcript_missing)
            }
            return
        }
        transcript = Transcript.Loading
        transcript =
            try {
                val cues = withContext(Dispatchers.Default) { WebVtt.parse(media.text(url)) }
                if (cues.isEmpty()) Transcript.Unavailable(R.string.transcript_empty)
                else Transcript.Loaded(cues)
            } catch (_: IOException) {
                Transcript.Unavailable(R.string.transcript_failed)
            }
    }

    fun unlock(password: String): Job? {
        val trimmed = password.trim()
        if (isUnlocking || trimmed.isEmpty()) return null
        isUnlocking = true
        unlockError = null
        return scope.launch {
            try {
                api.unlockCap(id, trimmed.take(MAX_PASSWORD))
                content = Content.Loading
                performLoad()
            } catch (failure: CapApiException) {
                unlockError = failure.error
            } finally {
                isUnlocking = false
            }
        }
    }

    fun playbackStarted(): Job? {
        if (trackedView || isOwner) return null
        trackedView = true
        return scope.launch {
            try {
                api.trackView(id, viewSession)
            } catch (_: CapApiException) {}
        }
    }

    fun reportPlaybackFailure() {
        playbackFailed = true
    }

    fun retry(): Job {
        content = Content.Loading
        return load()
    }

    fun refresh(): Job = scope.launch {
        val fresh =
            try {
                api.cap(id)
            } catch (failure: CapApiException) {
                session.toasts.show(failure.error)
                return@launch
            }
        if (playbackFailed) mediaUrl = null
        val attached = mediaUrl != null
        apply(fresh)
        attachPlaybackIfNeeded(fresh)
        refreshTranscript(fresh, attached)
    }

    private suspend fun refreshTranscript(fresh: CapDetail, attached: Boolean) {
        if (
            attached &&
                transcriptUrl == null &&
                fresh.transcriptionStatus == TranscriptionStatus.COMPLETE
        ) {
            refetchTranscriptUrl()
        }
        if (transcript is Transcript.Unavailable) transcript = Transcript.Idle
        loadTranscriptIfNeeded()
    }

    private suspend fun refetchTranscriptUrl() {
        try {
            transcriptUrl = api.playback(id).transcriptUrl
        } catch (_: CapApiException) {}
    }

    private companion object {
        const val MAX_PASSWORD = 512
        const val POLL_ATTEMPTS = 34
        val POLL_FIRST = 6.seconds
        val POLL_LONGEST = 30.seconds
        val viewSession: String by lazy {
            val alphabet = ('a'..'z') + ('A'..'Z') + ('0'..'9')
            String(CharArray(24) { alphabet.random() })
        }
    }
}
