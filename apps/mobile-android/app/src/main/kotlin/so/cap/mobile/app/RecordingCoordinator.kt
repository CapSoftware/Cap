package so.cap.mobile.app

import android.os.Build
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import java.io.File
import java.time.Instant
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.receiveAsFlow
import kotlinx.coroutines.launch
import so.cap.kit.CapApi
import so.cap.kit.CapApiException
import so.cap.kit.CapId
import so.cap.kit.RecordingCut
import so.cap.kit.RecordingJob
import so.cap.kit.RecordingProblem
import so.cap.kit.RecordingUploadEvent
import so.cap.kit.RecordingUploads
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.features.record.CaptureMode

sealed interface RecentStatus {
    data class Uploading(val fraction: Double) : RecentStatus

    data object Ready : RecentStatus

    data class Failed(val message: String) : RecentStatus
}

/** What can still be done with a recording that didn't upload. */
data class RecordingRescue(
    val retry: Boolean = true,
    val startOver: Boolean = false,
    val save: Boolean = false,
    val limited: Boolean = false,
    val saving: Saving = Saving.NO,
) {
    enum class Saving {
        NO,
        RUNNING,
        DONE,
    }
}

data class RecentRecording(
    val jobId: String,
    val status: RecentStatus,
    val capId: String? = null,
    val shareUrl: String? = null,
    val linkCopied: Boolean = false,
    val screen: Boolean = false,
    val durationSeconds: Double? = null,
    val createdAt: Instant? = null,
    val title: String? = null,
    val rescue: RecordingRescue = RecordingRescue(),
    /** What ended it, if nobody did. */
    val cut: RecordingCut? = null,
)

class RecordingCoordinator(
    val recordings: RecordingUploads,
    private val api: CapApi,
    private val scope: CoroutineScope,
    private val clipboard: (String) -> Unit,
    private val startUploads: () -> Unit,
    private val saveVideo: suspend (title: String, tracks: List<List<File>>) -> Boolean,
) : RecordingUploadFeed {
    var session: SessionModel? = null
        set(value) {
            val changed = value?.credentials?.userId != field?.credentials?.userId
            field = value
            if (changed) {
                recent = emptyList()
                links.clear()
                completions.clear()
                afterJobId = null
                refreshFailures()
                recovered?.let(::showRecovered)
                wantedAfter?.let(::openAfter)
            }
        }

    var isRecorderVisible = false
    var pendingOverlayMode: CaptureMode? by mutableStateOf(null)

    var recent: List<RecentRecording> by mutableStateOf(emptyList())
        private set

    var failedRecordings: List<RecentRecording> by mutableStateOf(emptyList())
        private set

    var afterJobId: String? by mutableStateOf(null)
        private set

    private val links = mutableMapOf<String, Pair<String, String>>()
    private val completions =
        object : LinkedHashMap<String, CompletedUpload>() {
            override fun removeEldestEntry(
                eldest: MutableMap.MutableEntry<String, CompletedUpload>?
            ) = size > KEPT
        }
    private var recovered: RecordingJob? = null
    private var wantedAfter: String? = null
    private var started = false

    private data class CompletedUpload(val durationSeconds: Double?, val cut: RecordingCut?)

    private val uploadUpdates = Channel<RecordingUploadUpdate>(Channel.UNLIMITED)

    override fun updates(): Flow<RecordingUploadUpdate> = uploadUpdates.receiveAsFlow()

    fun start() {
        if (started) return
        started = true
        scope.launch { recordings.feed.collect(::handle) }
    }

    fun cameraRecordingStopped(jobId: String) = recordingStopped(jobId, screen = false)

    fun screenRecordingStopped(jobId: String) = recordingStopped(jobId, screen = true)

    fun screenRecordingTooShort() {
        session?.toasts?.show("Recording was too short", CapIcons.Record, Toast.Style.Info)
    }

    private fun recordingStopped(jobId: String, screen: Boolean) {
        val link = links.remove(jobId)
        val completion = completions.remove(jobId)
        val job = recordings.job(jobId)
        if (job?.phase == RecordingJob.Phase.FAILED) {
            if (job.userId != session?.credentials?.userId) return
            insert(job.failedItem().copy(screen = screen))
            afterJobId = jobId
            refreshFailures()
            publish(job, LivePhase.Failed, job.failure)
            return
        }
        insert(
            RecentRecording(
                jobId,
                if (completion != null) RecentStatus.Ready else RecentStatus.Uploading(0.0),
                link?.first ?: job?.capId,
                link?.second ?: job?.shareUrl,
                durationSeconds = job?.durationSeconds ?: completion?.durationSeconds,
                screen = screen,
                createdAt = job?.createdAt,
                title = job?.title,
                cut = job?.cut ?: completion?.cut,
            )
        )
        afterJobId = jobId
        copyLinkIfNewest(jobId)
        recordings.job(jobId)?.let { publish(it, LivePhase.Uploading) }
        startUploads()
        session?.refreshLibraries()
    }

    // The upload can resume before anyone is signed in, so the recording waits for its session.
    private fun showRecovered(job: RecordingJob) {
        if (job.userId != session?.credentials?.userId) {
            recovered = job
            return
        }
        recovered = null
        if (afterJobId != null) return
        val now = recordings.job(job.id)
        insert(
            if (now?.phase == RecordingJob.Phase.FAILED) now.failedItem()
            else
                RecentRecording(
                    job.id,
                    if (now == null || now.isFinished) RecentStatus.Ready
                    else RecentStatus.Uploading(0.0),
                    now?.capId ?: job.capId,
                    now?.shareUrl ?: job.shareUrl,
                    durationSeconds = job.durationSeconds,
                    createdAt = job.createdAt,
                    title = job.title,
                    cut = RecordingCut.CAP_CLOSED,
                )
        )
        afterJobId = job.id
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

    /** The recording if its link is the one that has just been copied. */
    fun copied(jobId: String): RecentRecording? = recent.firstOrNull {
        it.jobId == jobId && it.linkCopied
    }

    fun copyLink(item: RecentRecording) {
        val shareUrl = item.shareUrl ?: return
        recent = recent.map { it.copy(linkCopied = it.jobId == item.jobId) }
        clipboard(shareUrl)
    }

    fun dismiss(item: RecentRecording) {
        recent = recent.filterNot { it.jobId == item.jobId }
    }

    fun afterItem(): RecentRecording? {
        val id = afterJobId ?: return null
        return recent.firstOrNull { it.jobId == id }
    }

    fun openAfter(jobId: String) {
        if (recent.none { it.jobId == jobId }) {
            val item =
                failedRecordings.firstOrNull { it.jobId == jobId }
                    ?: session?.let { unsentItem(jobId) }
            // A tap on a notice can open Cap before it knows who is signed in.
            wantedAfter = jobId.takeIf { item == null && session == null }
            insert(item ?: return)
        }
        wantedAfter = null
        afterJobId = jobId
    }

    /** Recorded and not sent yet, newest first. */
    fun waitingRecordings(): List<RecentRecording> {
        val userId = session?.credentials?.userId
        return recordings.jobs
            .filter { it.userId == userId && !RecordingUploads.isActive(it.id) }
            .mapNotNull { job -> recent.firstOrNull { it.jobId == job.id } ?: unsentItem(job.id) }
            .asReversed()
    }

    private fun unsentItem(jobId: String): RecentRecording? {
        val job =
            recordings.job(jobId)?.takeUnless {
                it.isFinished || it.phase == RecordingJob.Phase.RECORDING
            } ?: return null
        val sent = if (job.totalBytes > 0) job.uploadedBytes.toDouble() / job.totalBytes else 0.0
        return RecentRecording(
            job.id,
            RecentStatus.Uploading(sent),
            job.capId,
            job.shareUrl,
            durationSeconds = job.durationSeconds,
            createdAt = job.createdAt,
            title = job.title,
            cut = job.cut,
        )
    }

    fun dismissAfter() {
        afterJobId = null
    }

    fun retryAfter() {
        val item = afterItem() ?: return
        if (item.status !is RecentStatus.Failed) return
        if (item.durationSeconds == null) {
            session?.toasts?.show(item.status.message, CapIcons.Warning, Toast.Style.Error)
            return
        }
        if (recordings.retry(item.jobId)) uploadsAgain(item.jobId)
    }

    fun uploadAfterAsNewCap() {
        val item = afterItem() ?: return
        if (item.status !is RecentStatus.Failed || !recordings.startOver(item.jobId)) return
        update(item.jobId) { it.copy(capId = null, shareUrl = null, linkCopied = false) }
        uploadsAgain(item.jobId)
    }

    private fun uploadsAgain(jobId: String) {
        update(jobId) { it.copy(status = RecentStatus.Uploading(0.0)) }
        refreshFailures()
        startUploads()
    }

    fun saveAfter() {
        val item = afterItem() ?: return
        if (!item.rescue.save || item.rescue.saving != RecordingRescue.Saving.NO) return
        val title = item.title ?: return
        saving(item.jobId, RecordingRescue.Saving.RUNNING)
        scope.launch {
            val saved = saveVideo(title, recordings.playable(item.jobId))
            saving(
                item.jobId,
                if (saved) RecordingRescue.Saving.DONE else RecordingRescue.Saving.NO,
            )
            session
                ?.toasts
                ?.show(
                    if (saved) "Saved in Movies, in the Cap folder"
                    else "Couldn't save the video. Check the space on your phone.",
                    if (saved) CapIcons.CheckCircle else CapIcons.Warning,
                    if (saved) Toast.Style.Success else Toast.Style.Error,
                )
        }
    }

    private fun saving(jobId: String, state: RecordingRescue.Saving) =
        update(jobId) { it.copy(rescue = it.rescue.copy(saving = state)) }

    fun renameAfter(title: String) {
        val capId = afterItem()?.capId?.let(CapId::parse) ?: return
        scope.launch {
            try {
                api.updateTitle(capId, title)
                session?.refreshLibraries()
            } catch (_: CapApiException) {
                session
                    ?.toasts
                    ?.show(
                        "Couldn't rename the recording",
                        CapIcons.Warning,
                        Toast.Style.Error,
                    )
            }
        }
    }

    fun discardFailed(jobId: String) {
        if (failedRecordings.none { it.jobId == jobId }) return
        recordings.dismissFailed(jobId)?.let(::deleteCap)
    }

    private fun RecordingJob.failedItem(): RecentRecording {
        val previous = recent.firstOrNull { it.jobId == id }
        return RecentRecording(
            jobId = id,
            status = RecentStatus.Failed(failure ?: "The recording couldn't be uploaded."),
            capId = capId,
            shareUrl = shareUrl,
            linkCopied = previous?.linkCopied == true,
            screen = previous?.screen == true,
            durationSeconds = durationSeconds ?: recordedDuration,
            createdAt = createdAt,
            title = title,
            cut = cut,
            rescue = rescue(previous?.rescue?.saving ?: RecordingRescue.Saving.NO),
        )
    }

    private fun RecordingJob.rescue(saving: RecordingRescue.Saving): RecordingRescue {
        val problem = problem ?: RecordingProblem.TEMPORARY
        val save = recordings.playable(id).isNotEmpty()
        val startOver = problem.canStartOver && recordings.isWhole(id)
        return RecordingRescue(
            retry = problem.canRetry || !(save || startOver),
            startOver = startOver,
            save = save,
            limited = problem == RecordingProblem.PLAN,
            saving = saving,
        )
    }

    private fun refreshFailures() {
        val userId = session?.credentials?.userId
        failedRecordings =
            recordings.jobs.asReversed().mapNotNull { job ->
                if (
                    job.userId == userId &&
                        job.phase == RecordingJob.Phase.FAILED &&
                        !RecordingUploads.isActive(job.id)
                )
                    job.failedItem()
                else null
            }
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
                val job = recordings.job(event.jobId)
                if (job != null && job.phase != RecordingJob.Phase.RECORDING && !job.isFinished) {
                    publish(job, LivePhase.Uploading)
                    session?.refreshLibraries()
                }
            }
            is RecordingUploadEvent.Progress -> {
                if (event.total <= 0) return
                val job = recordings.job(event.jobId) ?: return
                if (job.phase == RecordingJob.Phase.RECORDING || job.isFinished) return
                publish(job, LivePhase.Uploading)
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
                if (recent.any { it.jobId == event.job.id }) completions.remove(event.job.id)
                else
                    completions[event.job.id] =
                        CompletedUpload(event.job.durationSeconds, event.job.cut)
                if (recovered?.id == event.job.id) recovered = event.job
                update(event.job.id) {
                    // A short upload can be over before the finished page has read its job.
                    it.copy(
                        status = RecentStatus.Ready,
                        durationSeconds = it.durationSeconds ?: event.job.durationSeconds,
                        createdAt = it.createdAt ?: event.job.createdAt,
                        title = it.title ?: event.job.title,
                        cut = it.cut ?: event.job.cut,
                    )
                }
                publish(event.job, LivePhase.Done)
                session?.refreshLibraries()
            }
            is RecordingUploadEvent.Recovered -> showRecovered(event.job)
            is RecordingUploadEvent.Failed -> {
                links.remove(event.job.id)
                val job = recordings.job(event.job.id) ?: return
                if (job.phase != RecordingJob.Phase.FAILED) return
                if (session != null && job.userId != session?.credentials?.userId) return
                // The recording goes on. What to do with it is asked once it has ended.
                if (RecordingUploads.isActive(job.id) && recent.none { it.jobId == job.id }) return
                update(job.id) { job.failedItem() }
                refreshFailures()
                publish(event.job, LivePhase.Failed, event.message)
                if (!isRecorderVisible) {
                    session?.toasts?.show(event.message, CapIcons.Warning, Toast.Style.Error)
                }
            }
            is RecordingUploadEvent.Retried -> {
                update(event.jobId) {
                    if (it.status is RecentStatus.Failed)
                        it.copy(status = RecentStatus.Uploading(0.0))
                    else it
                }
                refreshFailures()
                recordings.job(event.jobId)?.let { publish(it, LivePhase.Uploading) }
            }
            is RecordingUploadEvent.Discarded -> {
                if (event.job.phase == RecordingJob.Phase.FAILED) refreshFailures()
                links.remove(event.jobId)
                completions.remove(event.jobId)
                if (recovered?.id == event.jobId) recovered = null
                recent = recent.filterNot { it.jobId == event.jobId }
                if (afterJobId == event.jobId) afterJobId = null
                uploadUpdates.trySend(
                    RecordingUploadUpdate(event.jobId, event.job.capId, event.job.title, null)
                )
            }
        }
    }

    private fun publish(job: RecordingJob, phase: LivePhase, message: String? = null) {
        val capId = job.capId
        val fraction =
            if (job.totalBytes > 0) job.uploadedBytes.toDouble() / job.totalBytes else 0.0
        val item = recent.firstOrNull { it.jobId == job.id }
        uploadUpdates.trySend(
            RecordingUploadUpdate(
                job.id,
                capId,
                job.title,
                LiveState(
                    phase,
                    fraction,
                    message,
                    capId,
                    shareUrl = item?.shareUrl ?: links[job.id]?.second,
                    linkCopied = item?.linkCopied == true,
                    artKey = job.id,
                ),
                canRetry = job.problem?.canRetry != false,
                cut = job.cut,
                seconds = job.durationSeconds ?: 0.0,
            )
        )
    }

    private fun update(jobId: String, change: (RecentRecording) -> RecentRecording) {
        recent = recent.map { if (it.jobId == jobId) change(it) else it }
    }

    private fun insert(item: RecentRecording) {
        recent = (listOf(item) + recent.filterNot { it.jobId == item.jobId }).take(KEPT)
    }

    private fun copyLinkIfNewest(jobId: String) {
        val item = recent.firstOrNull() ?: return
        if (item.jobId != jobId || item.linkCopied || item.shareUrl == null) return
        copyLink(item)
        if (!isRecorderVisible && Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) {
            session?.toasts?.show("Link copied", CapIcons.Link)
        }
    }

    companion object {
        const val KEPT = 6
        const val SHOWN = 3
    }
}
