package so.cap.mobile.app

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.launch
import so.cap.kit.CapApi
import so.cap.kit.CapApiException
import so.cap.kit.CapId
import so.cap.kit.RecordingJob
import so.cap.kit.RecordingUploadEvent
import so.cap.kit.RecordingUploads
import so.cap.mobile.R
import so.cap.mobile.features.record.RecordModel

sealed interface RecentStatus {
    data class Uploading(val fraction: Double) : RecentStatus

    data object Ready : RecentStatus

    data class Failed(val message: String) : RecentStatus
}

data class RecentRecording(
    val jobId: String,
    val status: RecentStatus,
    val capId: String? = null,
    val shareUrl: String? = null,
    val linkCopied: Boolean = false,
)

class RecordingCoordinator(
    val recordings: RecordingUploads,
    private val api: CapApi,
    private val scope: CoroutineScope,
    private val clipboard: (String) -> Unit,
    private val startUploads: () -> Unit,
) {
    var session: SessionModel? = null
    var activeModel: RecordModel? = null
    var isRecorderVisible = false

    var recent: List<RecentRecording> by mutableStateOf(emptyList())
        private set

    private val links = mutableMapOf<String, Pair<String, String>>()
    private var started = false

    fun start() {
        if (started) return
        started = true
        scope.launch { recordings.events.collect(::handle) }
    }

    fun cameraRecordingStopped(jobId: String) {
        val link = links.remove(jobId)
        insert(RecentRecording(jobId, RecentStatus.Uploading(0.0), link?.first, link?.second))
        copyLinkIfNewest(jobId)
        startUploads()
        session?.refreshLibraries()
    }

    fun deleteCap(capId: String) {
        val id = CapId.parse(capId) ?: return
        scope.launch {
            try {
                api.deleteCap(id)
                session?.refreshLibraries()
            } catch (_: CapApiException) {}
        }
    }

    fun copyLink(item: RecentRecording) {
        val shareUrl = item.shareUrl ?: return
        clipboard(shareUrl)
        recent = recent.map { it.copy(linkCopied = it.jobId == item.jobId) }
    }

    fun dismiss(item: RecentRecording) {
        recent = recent.filterNot { it.jobId == item.jobId }
    }

    private fun handle(event: RecordingUploadEvent) {
        when (event) {
            is RecordingUploadEvent.Created -> {
                if (recent.any { it.jobId == event.jobId }) {
                    update(event.jobId) { it.copy(capId = event.capId, shareUrl = event.shareUrl) }
                    copyLinkIfNewest(event.jobId)
                } else {
                    links[event.jobId] = event.capId to event.shareUrl
                }
                if (recordings.job(event.jobId)?.phase != RecordingJob.Phase.RECORDING) {
                    session?.refreshLibraries()
                }
            }
            is RecordingUploadEvent.Progress -> {
                if (event.total <= 0) return
                if (recordings.job(event.jobId)?.phase == RecordingJob.Phase.RECORDING) return
                val fraction = event.uploaded.toDouble() / event.total
                update(event.jobId) {
                    if (it.status is RecentStatus.Uploading) {
                        it.copy(status = RecentStatus.Uploading(fraction))
                    } else {
                        it
                    }
                }
            }
            is RecordingUploadEvent.Completed -> {
                update(event.job.id) { it.copy(status = RecentStatus.Ready) }
                session?.refreshLibraries()
            }
            is RecordingUploadEvent.Failed -> {
                links.remove(event.job.id)
                update(event.job.id) { it.copy(status = RecentStatus.Failed(event.message)) }
                activeModel?.uploadFailed(event.job.id)
                if (!isRecorderVisible) {
                    session?.toasts?.show(event.message, R.drawable.ic_warning, Toast.Style.Error)
                }
                recordings.dismissFailed(event.job.id)
                event.job.capId?.let(::deleteCap)
            }
            is RecordingUploadEvent.Discarded -> Unit
        }
    }

    private fun update(jobId: String, change: (RecentRecording) -> RecentRecording) {
        recent = recent.map { if (it.jobId == jobId) change(it) else it }
    }

    private fun insert(item: RecentRecording) {
        recent = (listOf(item) + recent).take(KEPT)
    }

    private fun copyLinkIfNewest(jobId: String) {
        val item = recent.firstOrNull() ?: return
        if (item.jobId != jobId || item.linkCopied || item.shareUrl == null) return
        copyLink(item)
        if (!isRecorderVisible) session?.toasts?.show("Link copied", R.drawable.ic_link)
    }

    companion object {
        const val KEPT = 6
        const val SHOWN = 3
    }
}
