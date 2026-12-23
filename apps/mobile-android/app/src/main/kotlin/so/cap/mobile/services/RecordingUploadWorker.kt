package so.cap.mobile.services

import android.content.Context
import android.content.pm.ServiceInfo
import androidx.work.Constraints
import androidx.work.CoroutineWorker
import androidx.work.ExistingWorkPolicy
import androidx.work.ForegroundInfo
import androidx.work.NetworkType
import androidx.work.OneTimeWorkRequestBuilder
import androidx.work.OutOfQuotaPolicy
import androidx.work.WorkManager
import androidx.work.WorkerParameters
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import so.cap.kit.RecordingUploads
import so.cap.mobile.CapApplication
import so.cap.mobile.R
import so.cap.mobile.app.LiveKind
import so.cap.mobile.app.LivePhase
import so.cap.mobile.app.LiveState
import so.cap.mobile.app.Notifications

class RecordingUploadWorker(context: Context, parameters: WorkerParameters) :
    CoroutineWorker(context, parameters) {
    override suspend fun doWork(): Result {
        val services = (applicationContext as CapApplication).services
        val uploads = services.recordingUploads
        withContext(Dispatchers.Main) { services.recordingCoordinator.start() }
        return upload(promote = { setForeground(getForegroundInfo()) }) {
            uploads.resumeAll()
            uploads.awaitNoUnfinishedJobs()
            services.refreshLatestCaps()
        }
    }

    override suspend fun getForegroundInfo(): ForegroundInfo {
        val notifications = (applicationContext as CapApplication).services.notifications
        val starting =
            notifications.upload(
                applicationContext.getString(R.string.recording_upload_title),
                LiveKind.Recording,
                LiveState(LivePhase.Finishing),
                stale = false,
            )
        val type = ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC
        return if (ScreenRecordingService.isCapturing()) {
            ForegroundInfo(QUIET_NOTIFICATION, starting, type)
        } else {
            ForegroundInfo(Notifications.CAPTURE, notifications.upload ?: starting, type)
        }
    }

    companion object {
        private const val WORK_NAME = "recording-uploads"
        private const val QUIET_NOTIFICATION = 2

        internal suspend fun upload(
            promote: suspend () -> Unit,
            transfer: suspend () -> Unit,
        ): Result {
            try {
                promote()
            } catch (_: IllegalStateException) {}
            transfer()
            return Result.success()
        }

        fun enqueue(context: Context) {
            val request =
                OneTimeWorkRequestBuilder<RecordingUploadWorker>()
                    .setConstraints(
                        Constraints.Builder().setRequiredNetworkType(NetworkType.CONNECTED).build()
                    )
                    .setExpedited(OutOfQuotaPolicy.RUN_AS_NON_EXPEDITED_WORK_REQUEST)
                    .build()
            WorkManager.getInstance(context)
                .enqueueUniqueWork(WORK_NAME, ExistingWorkPolicy.KEEP, request)
        }

        fun enqueueIfUnfinished(context: Context, uploads: RecordingUploads) {
            if (uploads.jobs.any { !it.isFinished }) enqueue(context)
        }
    }
}
