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
import java.io.IOException
import java.util.concurrent.TimeUnit
import so.cap.kit.CapApiError
import so.cap.kit.CapApiException
import so.cap.kit.CapId
import so.cap.mobile.CapApplication

class CapDeletionWorker(context: Context, parameters: WorkerParameters) :
    CoroutineWorker(context, parameters) {
    override suspend fun doWork(): Result {
        val capId = inputData.getString(CAP_ID) ?: return Result.failure()
        val services = (applicationContext as CapApplication).services
        try {
            services.pendingUploads.remove(capId)
        } catch (_: IOException) {
            return Result.retry()
        }
        val id = CapId.parse(capId) ?: return Result.success()
        return try {
            services.api.deleteCap(id)
            Result.success()
        } catch (error: CapApiException) {
            when {
                error.error == CapApiError.NotFound -> Result.success()
                error.error.isRetryable -> Result.retry()
                else -> Result.failure()
            }
        }
    }

    companion object {
        private const val CAP_ID = "capId"

        fun workName(capId: String) = "delete-cap-$capId"

        fun enqueue(workManager: WorkManager, capId: String) {
            val request =
                OneTimeWorkRequestBuilder<CapDeletionWorker>()
                    .setInputData(workDataOf(CAP_ID to capId))
                    .setConstraints(
                        Constraints.Builder().setRequiredNetworkType(NetworkType.CONNECTED).build()
                    )
                    .setBackoffCriteria(BackoffPolicy.EXPONENTIAL, 30, TimeUnit.SECONDS)
                    .build()
            workManager.enqueueUniqueWork(workName(capId), ExistingWorkPolicy.KEEP, request)
        }
    }
}
