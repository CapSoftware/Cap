package so.cap.mobile.services

import android.content.Context
import androidx.work.BackoffPolicy
import androidx.work.Constraints
import androidx.work.CoroutineWorker
import androidx.work.ExistingWorkPolicy
import androidx.work.NetworkType
import androidx.work.OneTimeWorkRequestBuilder
import androidx.work.WorkManager
import androidx.work.WorkerParameters
import androidx.work.workDataOf
import java.io.File
import java.util.concurrent.TimeUnit
import so.cap.kit.CapJson
import so.cap.kit.PendingUpload
import so.cap.kit.UploadError
import so.cap.kit.UploadException
import so.cap.kit.UploadTarget
import so.cap.mobile.CapApplication

class UploadWorker(context: Context, parameters: WorkerParameters) :
    CoroutineWorker(context, parameters) {
    private val services
        get() = (applicationContext as CapApplication).services

    override suspend fun doWork(): Result {
        val capId = inputData.getString(CAP_ID) ?: return Result.failure()
        val record =
            services.pendingUploads.records.firstOrNull { it.capId == capId }
                ?: return Result.failure()
        if (services.vault.credentials?.userId != record.userId) {
            services.pendingUploads.remove(capId)
            return failure(SIGNED_OUT)
        }
        if (record.state == PendingUpload.State.UPLOADING) {
            transfer(record)?.let {
                return it
            }
        }
        return Result.success()
    }

    private suspend fun transfer(record: PendingUpload): Result? {
        val target =
            inputData.getString(TARGET)?.let {
                CapJson.json.decodeFromString(UploadTarget.serializer(), it)
            } ?: return Result.failure()
        val prepared =
            try {
                services.uploads.prepareRequest(
                    file = File(record.sourceFile),
                    fileName = inputData.getString(FILE_NAME).orEmpty(),
                    contentType = inputData.getString(CONTENT_TYPE).orEmpty(),
                    size = record.contentLength,
                    target = target,
                    workDirectory = services.pendingUploads.directory,
                )
            } catch (error: UploadException) {
                services.pendingUploads.remove(record.capId)
                return failure(error.error.description)
            }
        prepared.temporaryBody?.let {
            services.pendingUploads.add(record.copy(temporaryBody = it.path))
        }
        try {
            services.uploads.send(prepared)
        } catch (error: UploadException) {
            val reason = error.error
            if (reason is UploadError.Transport && reason.error.isRetryable) return Result.retry()
            services.pendingUploads.remove(record.capId)
            return failure(reason.description)
        } finally {
            prepared.temporaryBody?.delete()
        }
        services.pendingUploads.markUploaded(record.capId)
        return null
    }

    private fun failure(message: String) = Result.failure(workDataOf(MESSAGE to message))

    companion object {
        const val TAG = "upload"
        const val MESSAGE = "message"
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
            target: UploadTarget,
        ) {
            val request =
                OneTimeWorkRequestBuilder<UploadWorker>()
                    .setInputData(
                        workDataOf(
                            CAP_ID to record.capId,
                            FILE_NAME to fileName,
                            CONTENT_TYPE to contentType,
                            TARGET to
                                CapJson.json.encodeToString(UploadTarget.serializer(), target),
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
