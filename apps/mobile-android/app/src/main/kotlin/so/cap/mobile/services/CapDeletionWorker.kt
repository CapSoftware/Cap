package so.cap.mobile.services

import android.content.Context
import androidx.work.BackoffPolicy
import androidx.work.Constraints
import androidx.work.CoroutineWorker
import androidx.work.ExistingWorkPolicy
import androidx.work.NetworkType
import androidx.work.OneTimeWorkRequestBuilder
import androidx.work.Operation
import androidx.work.WorkManager
import androidx.work.WorkerParameters
import androidx.work.workDataOf
import java.io.IOException
import java.util.concurrent.TimeUnit
import kotlin.time.Duration
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.withContext
import so.cap.kit.CapApiError
import so.cap.kit.CapApiException
import so.cap.kit.CapId
import so.cap.mobile.CapApplication
import so.cap.mobile.app.CapDeletions
import so.cap.mobile.app.DeletionWork

internal class CapDeletion(
    private val signedIn: () -> String?,
    private val delete: suspend (CapId) -> Unit,
) {
    enum class Outcome {
        Done,
        Retry,
        Failed,
    }

    suspend fun run(capId: CapId, owner: String): Outcome {
        if (signedIn() != owner) return Outcome.Retry
        return try {
            delete(capId)
            Outcome.Done
        } catch (error: CapApiException) {
            when (error.error) {
                CapApiError.NotFound -> Outcome.Done
                CapApiError.MissingSession,
                CapApiError.Unauthorized -> Outcome.Retry
                else -> if (error.error.isRetryable) Outcome.Retry else Outcome.Failed
            }
        }
    }
}

class CapDeletionWorker(context: Context, parameters: WorkerParameters) :
    CoroutineWorker(context, parameters) {
    override suspend fun doWork(): Result {
        val capId = inputData.getString(CAP_ID) ?: return Result.failure()
        val owner = inputData.getString(OWNER) ?: return Result.failure()
        val services = (applicationContext as CapApplication).services
        try {
            services.pendingUploads.ofCap(capId)?.let { services.pendingUploads.remove(it.id) }
        } catch (_: IOException) {
            return Result.retry()
        }
        val id = CapId.parse(capId) ?: return Result.success()
        val deletion =
            CapDeletion(signedIn = { services.vault.credentials?.userId }, services.api::deleteCap)
        return when (deletion.run(id, owner)) {
            CapDeletion.Outcome.Done -> {
                withContext(Dispatchers.IO) { services.editFiles.forget(capId) }
                Result.success()
            }
            CapDeletion.Outcome.Retry -> Result.retry()
            CapDeletion.Outcome.Failed -> Result.failure()
        }
    }

    companion object {
        private const val CAP_ID = "capId"
        private const val OWNER = "owner"

        fun workName(capId: String) = "delete-cap-$capId"

        fun ownerTag(owner: String) = "delete-caps-of-$owner"

        fun enqueue(
            workManager: WorkManager,
            capId: String,
            owner: String,
            after: Duration = Duration.ZERO,
        ): Operation {
            val request =
                OneTimeWorkRequestBuilder<CapDeletionWorker>()
                    .setInputData(workDataOf(CAP_ID to capId, OWNER to owner))
                    .addTag(ownerTag(owner))
                    .addTag(workName(capId))
                    .setInitialDelay(after.inWholeMilliseconds, TimeUnit.MILLISECONDS)
                    .setConstraints(
                        Constraints.Builder().setRequiredNetworkType(NetworkType.CONNECTED).build()
                    )
                    .setBackoffCriteria(BackoffPolicy.EXPONENTIAL, 30, TimeUnit.SECONDS)
                    .build()
            return workManager.enqueueUniqueWork(workName(capId), ExistingWorkPolicy.KEEP, request)
        }
    }
}

class CapDeletionWork(private val workManager: () -> WorkManager, private val owner: String) :
    DeletionWork {
    override fun schedule(id: CapId) {
        CapDeletionWorker.enqueue(workManager(), id.rawValue, owner, after = AFTER_UNDO)
    }

    override fun cancel(id: CapId) {
        workManager().cancelUniqueWork(CapDeletionWorker.workName(id.rawValue))
    }

    override suspend fun scheduled(): Set<CapId> {
        val prefix = CapDeletionWorker.workName("")
        return workManager()
            .getWorkInfosByTagFlow(CapDeletionWorker.ownerTag(owner))
            .first()
            .filterNot { it.state.isFinished }
            .flatMap { it.tags }
            .filter { it.startsWith(prefix) }
            .mapNotNullTo(mutableSetOf()) { CapId.parse(it.removePrefix(prefix)) }
    }

    private companion object {
        val AFTER_UNDO = CapDeletions.UNDO_WINDOW * 4
    }
}
