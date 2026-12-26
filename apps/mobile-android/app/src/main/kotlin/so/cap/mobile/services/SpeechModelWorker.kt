package so.cap.mobile.services

import android.content.Context
import androidx.work.CoroutineWorker
import androidx.work.ExistingWorkPolicy
import androidx.work.WorkManager
import androidx.work.WorkerParameters
import androidx.work.workDataOf
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import so.cap.kit.ModelDownloadException
import so.cap.kit.ModelFailure
import so.cap.kit.ModelState
import so.cap.mobile.CapApplication

class SpeechModelWorker(context: Context, parameters: WorkerParameters) :
    CoroutineWorker(context, parameters) {
    override suspend fun doWork(): Result {
        val services = (applicationContext as CapApplication).services
        val models = services.speechModels
        var told = -1L
        return try {
            models.store.download(models.model) { state ->
                if (state is ModelState.Downloading) {
                    val percent = state.received * 100 / state.total.coerceAtLeast(1)
                    if (percent == told) return@download
                    told = percent
                    setProgressAsync(workDataOf(RECEIVED to state.received, TOTAL to state.total))
                }
            }
            models.refresh()
            for (project in
                withContext(Dispatchers.IO) { services.studioProjects.wantingSpeech() }) {
                TranscriptionWorker.start(
                    WorkManager.getInstance(applicationContext),
                    project,
                    ExistingWorkPolicy.APPEND_OR_REPLACE,
                )
            }
            Result.success()
        } catch (failure: ModelDownloadException) {
            if (failure.failure == ModelFailure.NETWORK && runAttemptCount < MAX_RETRIES) {
                Result.retry()
            } else {
                Result.failure(workDataOf(FAILURE to failure.failure.name))
            }
        }
    }

    companion object {
        const val RECEIVED = "received"
        const val TOTAL = "total"
        const val FAILURE = "failure"
        private const val MAX_RETRIES = 5
    }
}
