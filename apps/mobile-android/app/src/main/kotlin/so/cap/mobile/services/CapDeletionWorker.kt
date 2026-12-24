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
import java.io.IOException
import java.time.Instant
import java.util.concurrent.TimeUnit
import kotlin.time.Duration
import kotlin.time.toJavaDuration
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import so.cap.kit.CapApiError
import so.cap.kit.CapApiException
import so.cap.kit.CapId
import so.cap.kit.PendingDeletion
import so.cap.kit.PendingDeletions
import so.cap.mobile.CapApplication
import so.cap.mobile.app.CapDeletions
import so.cap.mobile.app.DeletionWork

internal class CapDeletion(
    private val signedIn: () -> String?,
    private val delete: suspend (CapId) -> Unit,
) {
    enum class Outcome {
        Done,
        /** This Cap can't be deleted yet. The next one may be. */
        Retry,
        /** Nothing can be deleted yet. */
        Wait,
        Failed,
    }

    suspend fun run(capId: CapId, owner: String): Outcome {
        if (signedIn() != owner) return Outcome.Retry
        return try {
            delete(capId)
            Outcome.Done
        } catch (_: IOException) {
            Outcome.Retry
        } catch (error: CapApiException) {
            when (error.error) {
                CapApiError.NotFound -> Outcome.Done
                CapApiError.MissingSession,
                CapApiError.Unauthorized,
                CapApiError.Cancelled,
                CapApiError.Offline,
                CapApiError.TimedOut,
                CapApiError.RateLimited -> Outcome.Wait
                else -> if (error.error.isRetryable) Outcome.Retry else Outcome.Failed
            }
        }
    }

    /** Goes through what is due in [kept], and whether that leaves nothing for another time. */
    suspend fun runAll(
        kept: PendingDeletions,
        now: Instant = Instant.now(),
        deleted: suspend (PendingDeletion) -> Unit = {},
    ): Boolean {
        for (deletion in kept.records) {
            if (deletion.dueAt > now || deletion.capId !in kept) continue
            val id = CapId.parse(deletion.capId)
            val outcome = if (id == null) Outcome.Failed else run(id, deletion.owner)
            if (outcome == Outcome.Wait) return false
            if (outcome == Outcome.Retry) continue
            if (outcome == Outcome.Done) deleted(deletion)
            kept.remove(listOf(deletion.capId))
        }
        return kept.records.isEmpty()
    }
}

/** Tells the server about every deletion this phone keeps, as one piece of work for all of them. */
class CapDeletionWorker(context: Context, parameters: WorkerParameters) :
    CoroutineWorker(context, parameters) {
    override suspend fun doWork(): Result =
        withContext(Dispatchers.IO) {
            val services = (applicationContext as CapApplication).services
            val uploads = services.pendingUploads
            val deletion =
                CapDeletion(signedIn = { services.vault.credentials?.userId }) { id ->
                    uploads.ofCap(id.rawValue)?.let { uploads.remove(it.id) }
                    services.api.deleteCap(id)
                }
            val finished =
                deletion.runAll(services.deletions.kept) { services.editFiles.forget(it.capId) }
            if (finished) Result.success() else Result.retry()
        }
}

/**
 * The deletions this phone still has to tell the server about. However many there are, one piece of
 * work waits for the network with them.
 */
class CapDeletionQueue(
    internal val kept: PendingDeletions,
    private val workManager: () -> WorkManager,
) {
    /** Starts afresh, so that a new deletion doesn't wait out the pause an old one has earned. */
    @Synchronized
    fun add(
        capIds: Collection<String>,
        owner: String,
        after: Duration = Duration.ZERO,
    ): Operation {
        val now = Instant.now()
        kept.add(capIds, owner, now + after.toJavaDuration())
        val first = kept.records.minOfOrNull { it.dueAt } ?: now
        val wait = java.time.Duration.between(now, first).toMillis().coerceAtLeast(0)
        val request =
            OneTimeWorkRequestBuilder<CapDeletionWorker>()
                .setInitialDelay(wait, TimeUnit.MILLISECONDS)
                .setConstraints(
                    Constraints.Builder().setRequiredNetworkType(NetworkType.CONNECTED).build()
                )
                .setBackoffCriteria(BackoffPolicy.EXPONENTIAL, 30, TimeUnit.SECONDS)
                .build()
        return workManager().enqueueUniqueWork(WORK, ExistingWorkPolicy.REPLACE, request)
    }

    @Synchronized
    fun remove(capIds: Collection<String>) {
        kept.remove(capIds)
        if (kept.records.isEmpty()) workManager().cancelUniqueWork(WORK)
    }

    private companion object {
        const val WORK = "delete-caps"
    }
}

class CapDeletionWork(private val queue: CapDeletionQueue, private val owner: String) :
    DeletionWork {
    private val scope = CoroutineScope(SupervisorJob() + inOrder)

    override fun schedule(ids: Collection<CapId>) {
        scope.launch { queue.add(ids.map { it.rawValue }, owner, after = AFTER_UNDO) }
    }

    override fun cancel(ids: Collection<CapId>) {
        scope.launch { queue.remove(ids.map { it.rawValue }) }
    }

    override suspend fun scheduled(): Set<CapId> =
        withContext(inOrder) {
            queue.kept.records
                .filter { it.owner == owner }
                .mapNotNullTo(mutableSetOf()) { CapId.parse(it.capId) }
        }

    private companion object {
        val AFTER_UNDO = CapDeletions.UNDO_WINDOW * 4
        val inOrder = Dispatchers.IO.limitedParallelism(1)
    }
}
