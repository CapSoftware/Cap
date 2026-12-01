package so.cap.mobile.features.cap

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch
import so.cap.kit.CapAccessStatus
import so.cap.kit.CapApi
import so.cap.kit.CapApiError
import so.cap.kit.CapApiException
import so.cap.kit.CapDetail
import so.cap.kit.CapId
import so.cap.kit.SafeUrl
import so.cap.kit.ShareTarget
import so.cap.mobile.app.SessionModel

class CapDetailModel(
    val target: ShareTarget,
    private val api: CapApi,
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

    val id: CapId
        get() = target.id

    var content: Content by mutableStateOf(Content.Loading)
        private set

    var mediaUrl: String? by mutableStateOf(null)
        private set

    var playbackFailed by mutableStateOf(false)
        private set

    private var loading: Job? = null

    val detail: CapDetail?
        get() = (content as? Content.Loaded)?.detail

    val isOwner: Boolean
        get() = detail?.cap?.isOwned(session.credentials.userId) == true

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
        content = Content.Loaded(fresh)
        if (fresh.cap.isOwned(session.credentials.userId)) session.capChanged(fresh.cap)
    }

    private suspend fun attachPlaybackIfNeeded(detail: CapDetail) {
        if (mediaUrl != null || detail.viewer.isScreenshot || detail.viewer.overShareLimit) return
        val playback =
            try {
                api.playback(id)
            } catch (_: CapApiException) {
                playbackFailed = !detail.cap.isProcessing
                return
            }
        val url = SafeUrl.media(playback.url, api.environment)
        if (url == null) playbackFailed = true else mediaUrl = url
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
        apply(fresh)
        attachPlaybackIfNeeded(fresh)
    }
}
