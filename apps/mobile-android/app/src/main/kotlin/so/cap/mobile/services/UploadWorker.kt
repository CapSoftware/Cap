package so.cap.mobile.services

import android.app.Notification
import android.content.Context
import android.content.pm.ServiceInfo
import androidx.work.BackoffPolicy
import androidx.work.Constraints
import androidx.work.CoroutineWorker
import androidx.work.ExistingWorkPolicy
import androidx.work.ForegroundInfo
import androidx.work.NetworkType
import androidx.work.OneTimeWorkRequestBuilder
import androidx.work.WorkManager
import androidx.work.WorkerParameters
import androidx.work.workDataOf
import java.io.File
import java.io.IOException
import java.util.concurrent.TimeUnit
import kotlin.math.min
import kotlin.time.Duration
import kotlin.time.Duration.Companion.seconds
import kotlin.time.TimeMark
import kotlin.time.TimeSource
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.launch
import so.cap.kit.CapApiError
import so.cap.kit.CapApiException
import so.cap.kit.CapId
import so.cap.kit.CapJson
import so.cap.kit.PendingUpload
import so.cap.kit.UploadException
import so.cap.kit.UploadTarget
import so.cap.kit.withLiveTarget
import so.cap.mobile.CapApplication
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
        val capId = inputData.getString(CAP_ID) ?: return Result.failure()
        val record =
            services.pendingUploads.records.firstOrNull { it.capId == capId }
                ?: return Result.failure()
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
                    upload(capId, record)
                } catch (_: IOException) {
                    Result.retry()
                } finally {
                    update.stop()
                }
            if (result == Result.retry()) showWaiting(record)
            result
        }
    }

    private fun forget(capId: String) {
        try {
            services.pendingUploads.remove(capId)
        } catch (_: IOException) {}
    }

    private fun PendingUpload.liveState(
        phase: LivePhase,
        fraction: Double = 0.0,
        message: String? = null,
    ) = LiveState(phase, fraction, message, capId, shareUrl, linkCopied)

    private suspend fun upload(capId: String, record: PendingUpload): Result {
        val id = CapId.parse(capId)
        val user = services.vault.credentials?.userId ?: return Result.retry()
        if (user != record.userId || id == null) {
            forget(capId)
            return failure(record, SIGNED_OUT)
        }
        if (record.state == PendingUpload.State.UPLOADING) {
            live?.update(record.liveState(LivePhase.Uploading), force = true)
            transfer(id, record)?.let {
                return it
            }
        }
        setProgress(workDataOf(FRACTION to 1.0, FINISHING to true))
        live?.update(record.liveState(LivePhase.Finishing, 1.0), force = true)
        try {
            services.api.completeUpload(id, record.rawFileKey, record.contentLength)
        } catch (error: CapApiException) {
            if (error.error.isRetryable || error.error == CapApiError.MissingSession) {
                return Result.retry()
            }
            forget(capId)
            return failure(record, error.error.description)
        }
        forget(capId)
        finish(record, record.liveState(LivePhase.Done, 1.0))
        services.refreshLatestCaps()
        return Result.success()
    }

    private suspend fun transfer(capId: CapId, record: PendingUpload): Result? {
        val target =
            inputData.getString(TARGET)?.let {
                CapJson.json.decodeFromString(UploadTarget.serializer(), it)
            } ?: return Result.failure()
        val contentType = inputData.getString(CONTENT_TYPE).orEmpty()
        try {
            withLiveTarget(
                target = target,
                issuedAt = record.createdAt,
                refresh = {
                    services.api.freshUploadTarget(capId, record.rawFileKey, contentType)
                },
            ) {
                send(record, it, contentType)
            }
        } catch (error: UploadException) {
            val reason = error.error
            if (reason.isRetryable) return Result.retry()
            forget(record.capId)
            return failure(record, reason.description)
        } catch (error: CapApiException) {
            if (error.error.isRetryable || error.error == CapApiError.MissingSession) {
                return Result.retry()
            }
            forget(record.capId)
            return failure(record, error.error.description)
        }
        services.pendingUploads.markUploaded(record.capId)
        record.screenshot?.let(services.screenshotProjects::markUploaded)
        return null
    }

    private suspend fun send(record: PendingUpload, target: UploadTarget, contentType: String) {
        val prepared =
            services.uploads.prepareRequest(
                file = File(record.sourceFile),
                fileName = inputData.getString(FILE_NAME).orEmpty(),
                contentType = contentType,
                size = record.contentLength,
                target = target,
                workDirectory = services.pendingUploads.directory,
            )
        prepared.temporaryBody?.let {
            services.pendingUploads.attachTemporaryBody(record.capId, it)
        }
        val sent = MutableStateFlow(0L)
        try {
            coroutineScope {
                val reporting = launch { sent.collect { reportProgress(record, it) } }
                services.uploads.send(prepared) { bytes, _ -> sent.value = bytes }
                reporting.cancel()
            }
        } finally {
            prepared.temporaryBody?.delete()
        }
    }

    private suspend fun reportProgress(record: PendingUpload, sent: Long) {
        val total = record.contentLength
        val fraction = if (total > 0) min(1.0, sent.toDouble() / total) else 0.0
        if (fraction >= 1 || fraction - lastFraction >= 0.005) {
            lastFraction = fraction
            setProgress(workDataOf(FRACTION to fraction))
        }
        val phase = if (fraction < 1) LivePhase.Uploading else LivePhase.Finishing
        live?.update(record.liveState(phase, fraction))
        if (record.isImage || !serverReports.shouldReport(finished = sent >= total)) return
        val capId = CapId.parse(record.capId) ?: return
        try {
            services.api.updateUploadProgress(capId, sent, total)
        } catch (_: CapApiException) {}
    }

    private suspend fun showInForeground(record: PendingUpload, notification: Notification) {
        try {
            setForeground(
                ForegroundInfo(
                    Notifications.uploadId(record.capId),
                    notification,
                    ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC,
                )
            )
            notifications.cancel(record.capId)
        } catch (_: IllegalStateException) {}
    }

    private fun showWaiting(record: PendingUpload) {
        notifications.post(
            record.capId,
            notifications.upload(
                record.title,
                record.kind,
                record.liveState(LivePhase.Waiting),
                stale = false,
            ),
        )
    }

    private fun failure(record: PendingUpload, message: String): Result {
        finish(record, record.liveState(LivePhase.Failed, message = message))
        return Result.failure(workDataOf(MESSAGE to message))
    }

    private fun finish(record: PendingUpload, state: LiveState) {
        live?.stop()
        notifications.cancel(Notifications.uploadId(record.capId))
        if (state.phase == LivePhase.Done && applicationContext.capOnScreen()) return
        notifications.post(
            record.capId,
            notifications.upload(record.title, record.kind, state, stale = false),
        )
    }

    companion object {
        const val TAG = "upload"
        const val MESSAGE = "message"
        const val FRACTION = "fraction"
        const val FINISHING = "finishing"
        private const val CAP_ID = "capId"
        private const val FILE_NAME = "fileName"
        private const val CONTENT_TYPE = "contentType"
        private const val TARGET = "target"
        private const val SIGNED_OUT = "Signed out before the upload finished."

        fun workName(capId: String) = "upload-$capId"

        fun start(
            workManager: WorkManager,
            record: PendingUpload,
            fileName: String,
            contentType: String,
            target: UploadTarget?,
        ) {
            val request =
                OneTimeWorkRequestBuilder<UploadWorker>()
                    .setInputData(
                        workDataOf(
                            CAP_ID to record.capId,
                            FILE_NAME to fileName,
                            CONTENT_TYPE to contentType,
                            TARGET to
                                target?.let {
                                    CapJson.json.encodeToString(UploadTarget.serializer(), it)
                                },
                        )
                    )
                    .setConstraints(
                        Constraints.Builder().setRequiredNetworkType(NetworkType.CONNECTED).build()
                    )
                    .setBackoffCriteria(BackoffPolicy.EXPONENTIAL, 30, TimeUnit.SECONDS)
                    .addTag(TAG)
                    .build()
            workManager.enqueueUniqueWork(workName(record.capId), ExistingWorkPolicy.KEEP, request)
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
