package so.cap.mobile.features.edit

import androidx.compose.runtime.mutableStateMapOf
import java.util.UUID
import kotlin.time.Duration.Companion.seconds
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.launch
import so.cap.kit.CapApi
import so.cap.kit.CapApiError
import so.cap.kit.CapApiException
import so.cap.kit.CapEditState
import so.cap.kit.CapId
import so.cap.kit.CapSummary
import so.cap.kit.EditTimeline
import so.cap.kit.UploadPhase
import so.cap.kit.UploadProgress
import so.cap.kit.rendered
import so.cap.mobile.app.Toast
import so.cap.mobile.app.ToastCenter
import so.cap.mobile.app.pollWithBackoff
import so.cap.mobile.designsystem.CapIcons

/**
 * Follows edits after the editor has closed, for as long as the session lives. The server answers a
 * save at once and renders later, and a render that fails only shows as a video that didn't change.
 */
class EditSaves(
    private val api: CapApi,
    private val scope: CoroutineScope,
    private val toasts: ToastCenter,
    private val capChanged: (String, (CapSummary) -> CapSummary) -> Unit,
) {
    sealed interface Request {
        data class Cut(val timeline: EditTimeline) : Request

        data object Restore : Request
    }

    private class Unsaved(val timeline: EditTimeline, val before: Double, val toast: UUID)

    private val uploads = mutableStateMapOf<String, UploadProgress>()
    private val jobs = mutableMapOf<String, Job>()
    private val unsaved = mutableMapOf<String, Unsaved>()

    /** Caps somebody wants to go on editing after a render failed. */
    val again = Channel<CapId>(Channel.CONFLATED)

    /** What the server last said about an edit it is still working on. */
    fun progress(id: CapId): UploadProgress? = uploads[id.rawValue]

    /** The page asks too, and what it heard is what it goes on showing until the edit is done. */
    fun heard(id: CapId, upload: UploadProgress) {
        if (id.rawValue in uploads) show(id, upload)
    }

    /** Cuts whose render failed, if they still fit the video. */
    fun takeUnsaved(id: CapId, duration: Double): EditTimeline? =
        forgetUnsaved(id)?.takeIf { it.before == duration }?.timeline

    fun isUnsaved(id: CapId): Boolean = id.rawValue in unsaved

    private fun forgetUnsaved(id: CapId): Unsaved? =
        unsaved.remove(id.rawValue)?.also { toasts.dismiss(it.toast) }

    fun accepted(id: CapId, request: Request, before: Double) {
        forgetUnsaved(id)
        show(id, STARTED)
        jobs.remove(id.rawValue)?.cancel()
        jobs[id.rawValue] = scope.launch {
            pollWithBackoff(POLL_FIRST, POLL_LONGEST) { settled(id, request, before) }
            jobs.remove(id.rawValue)
        }
    }

    internal suspend fun settled(id: CapId, request: Request, before: Double): Boolean {
        try {
            val status = api.capStatuses(listOf(id.rawValue)).firstOrNull { it.id == id.rawValue }
            val upload = status?.upload
            if (upload != null && upload.phase != UploadPhase.COMPLETE) {
                show(id, upload)
                if (upload.phase != UploadPhase.ERROR) return false
            }
            val state = api.editState(id)
            if (state.status == CapEditState.Status.BUSY) return false
            val fresh = api.cap(id).cap
            uploads.remove(id.rawValue)
            capChanged(id.rawValue) { fresh }
            finished(id, request, before, state)
            return true
        } catch (failure: CapApiException) {
            val gone = failure.error in GONE
            if (gone) uploads.remove(id.rawValue)
            return gone
        }
    }

    private fun finished(id: CapId, request: Request, before: Double, state: CapEditState) {
        val done =
            when (request) {
                is Request.Cut -> rendered(request.timeline.outputDuration, before, state.duration)
                Request.Restore -> !state.hasEdits
            }
        if (done) {
            toasts.show(if (request == Request.Restore) RESTORED else SAVED)
            return
        }
        val toast =
            toasts.show(
                if (request == Request.Restore) RESTORE_FAILED else SAVE_FAILED,
                CapIcons.Warning,
                Toast.Style.Error,
                Toast.Action(EDIT) { again.trySend(id) },
                stays = true,
            )
        if (request is Request.Cut) unsaved[id.rawValue] = Unsaved(request.timeline, before, toast)
    }

    private fun show(id: CapId, upload: UploadProgress) {
        uploads[id.rawValue] = upload
        capChanged(id.rawValue) { it.copy(upload = upload) }
    }

    companion object {
        const val SAVED = "Your edit is saved."
        const val RESTORED = "The original video is back."
        const val SAVE_FAILED = "Your edit didn't save, so the video is as it was."
        const val RESTORE_FAILED = "The original didn't come back."
        const val EDIT = "Edit"
        private val STARTED =
            UploadProgress(processingMessage = "Applying your edit", processingError = null)
        private val GONE =
            setOf(
                CapApiError.Unauthorized,
                CapApiError.MissingSession,
                CapApiError.NotFound,
                CapApiError.Forbidden,
            )
        private val POLL_FIRST = 2.seconds
        private val POLL_LONGEST = 5.seconds
    }
}
