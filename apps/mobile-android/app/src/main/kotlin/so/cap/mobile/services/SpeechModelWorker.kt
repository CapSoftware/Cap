package so.cap.mobile.services

import android.content.Context
import androidx.work.CoroutineWorker
import androidx.work.WorkerParameters
import androidx.work.workDataOf
import so.cap.kit.ModelDownloadException
import so.cap.kit.ModelFailure
import so.cap.kit.ModelState
import so.cap.mobile.CapApplication

class SpeechModelWorker(context: Context, parameters: WorkerParameters) :
    CoroutineWorker(context, parameters) {
    override suspend fun doWork(): Result {
        val models = (applicationContext as CapApplication).services.speechModels
        return try {
            models.store.download(models.model) { state ->
                if (state is ModelState.Downloading) {
                    setProgressAsync(workDataOf(RECEIVED to state.received, TOTAL to state.total))
                }
            }
            models.refresh()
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
