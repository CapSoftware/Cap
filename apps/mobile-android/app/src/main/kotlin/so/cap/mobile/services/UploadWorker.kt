package so.cap.mobile.services

import android.app.Notification
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.pm.ServiceInfo
import androidx.work.BackoffPolicy
import androidx.work.Constraints
import androidx.work.CoroutineWorker
import androidx.work.ExistingWorkPolicy
import androidx.work.ForegroundInfo
import androidx.work.NetworkType
import androidx.work.OneTimeWorkRequestBuilder
import androidx.work.Operation
import androidx.work.WorkManager
import androidx.work.WorkerParameters
import androidx.work.workDataOf
import java.io.File
import java.io.IOException
import java.time.Instant
import java.util.concurrent.TimeUnit
import kotlin.math.min
import kotlin.time.Duration
import kotlin.time.Duration.Companion.seconds
import kotlin.time.TimeMark
import kotlin.time.TimeSource
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import so.cap.kit.CapApiError
import so.cap.kit.CapApiException
import so.cap.kit.CapId
import so.cap.kit.PendingUpload
import so.cap.kit.StagedFile
import so.cap.kit.UploadError
import so.cap.kit.UploadException
import so.cap.kit.UploadRequest
import so.cap.kit.UploadTarget
import so.cap.kit.withLiveTarget
import so.cap.mobile.CapApplication
import so.cap.mobile.R
import so.cap.mobile.app.LiveKind
import so.cap.mobile.app.LivePhase
import so.cap.mobile.app.LiveState
import so.cap.mobile.app.LiveUpdate
import so.cap.mobile.app.Notifications
import so.cap.mobile.app.capOnScreen

val PendingUpload.kind: LiveKind
    get() = if (isImage) LiveKind.Image else LiveKind.Video

class UploadWorker(context: Context, parameters: WorkerParameters) :
    CoroutineWorker(context, parameters) {
    private val services
        get() = (applicationContext as CapApplication).services

    private val notifications
        get() = services.notifications

    private var lastFraction = -1.0
    private var live: LiveUpdate? = null
    private val serverReports = ProgressThrottle(5.seconds)

    override suspend fun doWork(): Result {
        val id = inputData.getString(ID) ?: return Result.failure()
        val record = services.pendingUploads.of(id) ?: return Result.failure()
        return coroutineScope {
            val update =
                LiveUpdate(this) { state, stale ->
                    showInForeground(
                        record,
                        notifications.upload(record.title, record.kind, state, stale),
                    )
                }
            live = update
            val result =
                try {
                    upload(record)
                } catch (_: IOException) {
                    Result.retry()
                } finally {
                    update.stop()
                }
            if (result == Result.retry()) waitForAnotherTry(record.id)
            result
        }
    }

    private fun PendingUpload.liveState(phase: LivePhase, fraction: Double = 0.0) =
        LiveState(phase, fraction, null, cap?.id, cap?.shareUrl, linkCopied && cap != null)

    private suspend fun upload(record: PendingUpload): Result {
        val user = services.vault.credentials?.userId ?: return Result.retry()
        if (user != record.userId) {
            return failure(record, SIGNED_OUT, canRetry = false)
        }
        return try {
            finish(if (record.state == PendingUpload.State.UPLOADING) transfer(record) else record)
        } catch (error: UploadException) {
            if (error.error.isRetryable) Result.retry()
            else
                failure(
                    startOver(record.id),
                    error.error.description,
                    canRetry = error.error != UploadError.FileUnavailable,
                )
        } catch (error: CapApiException) {
            if (error.error.isRetryable || error.error == CapApiError.MissingSession) Result.retry()
            else failure(startOver(record.id), error.error.description)
        }
    }

    private suspend fun finish(record: PendingUpload): Result {
        val cap = checkNotNull(record.cap)
        setProgress(workDataOf(FRACTION to 1.0, FINISHING to true))
        live?.update(record.liveState(LivePhase.Finishing, 1.0), force = true)
        services.api.completeUpload(
            checkNotNull(CapId.parse(cap.id)),
            cap.rawFileKey,
            record.file?.size ?: 0,
        )
        try {
            services.pendingUploads.remove(record.id)
        } catch (_: IOException) {}
        live?.stop()
        notifications.cancel(Notifications.uploadId(record.id))
        notifications.cancel(record.id)
        if (!applicationContext.capOnScreen()) {
            notifications.post(
                cap.id,
                notifications.upload(
                    record.title,
                    record.kind,
                    record.liveState(LivePhase.Done, 1.0),
                    stale = false,
                ),
            )
        }
        services.refreshLatestCaps()
        return Result.success(workDataOf(CAP_ID to cap.id, SHARE_URL to cap.shareUrl))
    }

    private suspend fun transfer(picked: PendingUpload): PendingUpload {
        val record = withCap(picked)
        val sent =
            try {
                send(record)
                record
            } catch (error: UploadException) {
                if (error.error != UploadError.TargetUnavailable) throw error
                // Where it was to go has expired, and the server can't renew it.
                withCap(startOver(record.id)).also { fresh ->
                    try {
                        send(fresh)
                    } catch (again: UploadException) {
                        if (again.error != UploadError.TargetUnavailable) throw again
                        throw UploadException(UploadError.Rejected(FORBIDDEN))
                    }
                }
            }
        val uploaded =
            keep(sent.id) { it.copy(state = PendingUpload.State.UPLOADED, temporaryBody = null) }
        uploaded.screenshot?.let(services.screenshotProjects::markUploaded)
        return uploaded
    }

    private fun keep(id: String, change: (PendingUpload) -> PendingUpload): PendingUpload =
        services.pendingUploads.update(id, change)
            ?: throw CancellationException("Given up while it was being sent")

    /** The Cap it had can't be finished any more, so nobody should find it in their library. */
    private suspend fun startOver(id: String): PendingUpload {
        val cap = services.pendingUploads.of(id)?.cap
        val record = keep(id, PendingUpload::startedOver)
        if (cap != null) {
            try {
                CapId.parse(cap.id)?.let { services.api.deleteCap(it) }
            } catch (_: CapApiException) {
                CapDeletionWorker.enqueue(services.workManager, cap.id, record.userId)
            }
            notifications.cancel(cap.id)
        }
        return record
    }

    private suspend fun withCap(record: PendingUpload): PendingUpload {
        if (record.cap != null) return record
        live?.update(record.liveState(LivePhase.Preparing), force = true)
        val file = checkNotNull(record.file)
        val cap =
            services.api.createUpload(
                UploadRequest(
                    organizationId = record.organizationId,
                    folderId = record.folderId,
                    fileName = file.fileName,
                    contentType = file.contentType,
                    contentLength = file.size,
                    durationSeconds = file.durationSeconds,
                    width = file.width,
                    height = file.height,
                    fps = file.fps,
                )
            )
        if (CapId.parse(cap.id) == null) throw CapApiException(CapApiError.InvalidResponse)
        val made =
            services.pendingUploads.update(record.id) {
                it.copy(cap = cap, capMadeAt = Instant.now())
            }
        if (made == null) {
            CapDeletionWorker.enqueue(services.workManager, cap.id, record.userId)
            throw CancellationException("Given up while its Cap was being made")
        }
        withContext(Dispatchers.IO) {
            val picked = File(file.path)
            if (record.isImage) notifications.art.saveImage(cap.id, picked)
            else notifications.art.saveVideo(cap.id, picked)
        }
        if (made.linkCopied && !made.copiedTogether) copyLink(cap.shareUrl)
        setProgress(workDataOf(FRACTION to 0.0))
        live?.update(made.liveState(LivePhase.Uploading), force = true)
        return made
    }

    private fun copyLink(link: String) {
        applicationContext
            .getSystemService(ClipboardManager::class.java)
            .setPrimaryClip(
                ClipData.newPlainText(
                    applicationContext.getString(R.string.cap_link_clip_label),
                    link,
                )
            )
    }

    private suspend fun send(record: PendingUpload) {
        val cap = checkNotNull(record.cap)
        val file = checkNotNull(record.file)
        withLiveTarget(
            target = cap.upload,
            issuedAt = record.capMadeAt ?: record.createdAt,
            refresh = {
                services.api.freshUploadTarget(
                    checkNotNull(CapId.parse(cap.id)),
                    cap.rawFileKey,
                    file.contentType,
                )
            },
        ) {
            send(record, file, it)
        }
    }

    private suspend fun send(record: PendingUpload, file: StagedFile, target: UploadTarget) {
        val prepared =
            services.uploads.prepareRequest(
                file = File(file.path),
                fileName = file.fileName,
                contentType = file.contentType,
                size = file.size,
                target = target,
                workDirectory = services.pendingUploads.directory,
            )
        prepared.temporaryBody?.let { body ->
            keep(record.id) { it.copy(temporaryBody = body.path) }
        }
        val sent = MutableStateFlow(0L)
        try {
            coroutineScope {
                val reporting = launch { sent.collect { reportProgress(record, it, file.size) } }
                services.uploads.send(prepared) { bytes, _ -> sent.value = bytes }
                reporting.cancel()
            }
        } finally {
            prepared.temporaryBody?.delete()
        }
    }

    private suspend fun reportProgress(record: PendingUpload, sent: Long, total: Long) {
        val fraction = if (total > 0) min(1.0, sent.toDouble() / total) else 0.0
        if (fraction >= 1 || fraction - lastFraction >= 0.005) {
            lastFraction = fraction
            setProgress(workDataOf(FRACTION to fraction))
        }
        val phase = if (fraction < 1) LivePhase.Uploading else LivePhase.Finishing
        live?.update(record.liveState(phase, fraction))
        if (record.isImage || !serverReports.shouldReport(finished = sent >= total)) return
        val capId = record.cap?.id?.let(CapId::parse) ?: return
        try {
            services.api.updateUploadProgress(capId, sent, total)
        } catch (_: CapApiException) {}
    }

    private suspend fun showInForeground(record: PendingUpload, notification: Notification) {
        try {
            setForeground(
                ForegroundInfo(
                    Notifications.uploadId(record.id),
                    notification,
                    ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC,
                )
            )
            notifications.cancel(record.id)
        } catch (_: IllegalStateException) {
            // Android lets nothing into the foreground while Cap is closed. The notice that said it
            // was waiting then follows the upload instead.
            notifications.post(record.id, notification)
        }
    }

    private fun waitForAnotherTry(id: String) {
        val record =
            services.pendingUploads.of(id)?.let { waiting ->
                // By the time it gets its link, someone may have copied something else.
                if (waiting.cap != null || !waiting.linkCopied) waiting
                else
                    try {
                        services.pendingUploads.update(id) { it.copy(linkCopied = false) }
                    } catch (_: IOException) {
                        waiting
                    }
            } ?: return
        notifications.post(
            id,
            notifications.upload(
                record.title,
                record.kind,
                record.liveState(LivePhase.Waiting),
                stale = false,
            ),
        )
    }

    private fun failure(
        record: PendingUpload,
        message: String,
        canRetry: Boolean = true,
    ): Result {
        if (canRetry) services.pendingUploads.update(record.id) { it.copy(failure = message) }
        else services.pendingUploads.remove(record.id)
        live?.stop()
        notifications.cancel(Notifications.uploadId(record.id))
        notifications.post(
            record.id,
            notifications.upload(
                record.title,
                record.kind,
                LiveState(LivePhase.Failed, message = message),
                stale = false,
                retry = record.id.takeIf { canRetry },
            ),
        )
        return Result.failure(workDataOf(MESSAGE to message))
    }

    companion object {
        const val TAG = "upload"
        const val MESSAGE = "message"
        const val FRACTION = "fraction"
        const val FINISHING = "finishing"
        const val CAP_ID = "capId"
        const val SHARE_URL = "shareUrl"
        private const val ID = "id"
        private const val SIGNED_OUT = "Signed out before the upload finished."
        private const val FORBIDDEN = 403

        /** [id] is the upload's own, since it can wait here for days before it has a Cap. */
        fun workName(id: String) = "upload-$id"

        /** Goes on when there is a network. [startNow] doesn't wait out the pause between tries. */
        fun start(workManager: WorkManager, id: String, startNow: Boolean = false): Operation {
            val request =
                OneTimeWorkRequestBuilder<UploadWorker>()
                    .setInputData(workDataOf(ID to id))
                    .setConstraints(
                        Constraints.Builder().setRequiredNetworkType(NetworkType.CONNECTED).build()
                    )
                    .setBackoffCriteria(BackoffPolicy.EXPONENTIAL, 30, TimeUnit.SECONDS)
                    .addTag(TAG)
                    .build()
            val policy = if (startNow) ExistingWorkPolicy.REPLACE else ExistingWorkPolicy.KEEP
            return workManager.enqueueUniqueWork(workName(id), policy, request)
        }
    }
}

class ProgressThrottle(
    private val interval: Duration,
    private val timeSource: TimeSource = TimeSource.Monotonic,
) {
    private var last: TimeMark? = null

    fun shouldReport(finished: Boolean): Boolean {
        val previous = last
        if (!finished && previous != null && previous.elapsedNow() < interval) return false
        last = timeSource.markNow()
        return true
    }
}
