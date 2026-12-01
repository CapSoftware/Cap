package so.cap.mobile.services

import android.content.Context
import android.content.pm.ServiceInfo
import androidx.work.Constraints
import androidx.work.CoroutineWorker
import androidx.work.ExistingWorkPolicy
import androidx.work.ForegroundInfo
import androidx.work.NetworkType
import androidx.work.OneTimeWorkRequestBuilder
import androidx.work.WorkManager
import androidx.work.WorkerParameters
import so.cap.kit.RecordingUploads
import so.cap.mobile.CapApplication
import so.cap.mobile.R
import so.cap.mobile.app.LiveKind
import so.cap.mobile.app.LivePhase
import so.cap.mobile.app.LiveState

class RecordingUploadWorker(context: Context, parameters: WorkerParameters) :
    CoroutineWorker(context, parameters) {
    override suspend fun doWork(): Result {
        val uploads = (applicationContext as CapApplication).services.recordingUploads
        setForeground(getForegroundInfo())
        uploads.resumeAll()
        uploads.awaitNoUnfinishedJobs()
        return Result.success()
    }

    override suspend fun getForegroundInfo(): ForegroundInfo =
        ForegroundInfo(
            NOTIFICATION_ID,
            (applicationContext as CapApplication)
                .services
                .notifications
                .upload(
                    applicationContext.getString(R.string.recording_upload_title),
                    LiveKind.Recording,
                    LiveState(LivePhase.Finishing),
                    stale = false,
                ),
            ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC,
        )

    companion object {
        private const val WORK_NAME = "recording-uploads"
        private const val NOTIFICATION_ID = 2

        fun enqueue(context: Context) {
            val request =
                OneTimeWorkRequestBuilder<RecordingUploadWorker>()
                    .setConstraints(
                        Constraints.Builder().setRequiredNetworkType(NetworkType.CONNECTED).build()
                    )
                    .build()
            WorkManager.getInstance(context)
                .enqueueUniqueWork(WORK_NAME, ExistingWorkPolicy.KEEP, request)
        }

        fun enqueueIfUnfinished(context: Context, uploads: RecordingUploads) {
            if (uploads.jobs.any { !it.isFinished }) enqueue(context)
        }
    }
}
