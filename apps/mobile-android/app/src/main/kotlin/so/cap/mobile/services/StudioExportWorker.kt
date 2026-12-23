package so.cap.mobile.services

import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.Build
import androidx.work.CoroutineWorker
import androidx.work.ExistingWorkPolicy
import androidx.work.ForegroundInfo
import androidx.work.OneTimeWorkRequestBuilder
import androidx.work.WorkManager
import androidx.work.WorkerParameters
import androidx.work.workDataOf
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.conflate
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.flow.transformWhile
import kotlinx.coroutines.withContext
import so.cap.mobile.CapApplication
import so.cap.mobile.features.studio.StudioExportState
import so.cap.mobile.features.studio.exportTimeLeft

/**
 * Keeps Cap running for an export and shows how far it is. If Android stops the app anyway, this
 * runs again and starts the export over.
 */
class StudioExportWorker(context: Context, parameters: WorkerParameters) :
    CoroutineWorker(context, parameters) {
    private val services
        get() = (applicationContext as CapApplication).services

    private val projectId: String
        get() = inputData.getString(PROJECT).orEmpty()

    override suspend fun doWork(): Result {
        val exports = services.studioExports
        val underWay =
            withContext(Dispatchers.Main.immediate) { exports.resume(projectId, runAttemptCount) }
        if (!underWay) return Result.success()
        exports.state
            .transformWhile { state ->
                val running =
                    (state as? StudioExportState.Running)?.takeIf {
                        it.request.project.id == projectId
                    }
                if (running != null) emit(running)
                running != null
            }
            .map {
                (it.whole * 100).toInt() to
                    exportTimeLeft(applicationContext.resources, it.remaining)
            }
            .distinctUntilChanged()
            .conflate()
            .collect { (percent, timeLeft) ->
                try {
                    setForeground(foreground(percent, timeLeft))
                } catch (_: IllegalStateException) {}
            }
        return Result.success()
    }

    private fun foreground(percent: Int, timeLeft: String): ForegroundInfo =
        ForegroundInfo(
            name(projectId).hashCode(),
            services.notifications.exporting(percent, timeLeft, cancelAction(applicationContext)),
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.VANILLA_ICE_CREAM) {
                ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PROCESSING
            } else {
                ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC
            },
        )

    companion object {
        const val TAG = "studio-export"
        private const val PROJECT = "project"

        private fun name(projectId: String) = "export-$projectId"

        fun start(workManager: WorkManager, projectId: String) {
            workManager.enqueueUniqueWork(
                name(projectId),
                ExistingWorkPolicy.REPLACE,
                OneTimeWorkRequestBuilder<StudioExportWorker>()
                    .setInputData(workDataOf(PROJECT to projectId))
                    .addTag(TAG)
                    .build(),
            )
        }

        fun cancel(workManager: WorkManager, projectId: String) {
            workManager.cancelUniqueWork(name(projectId))
        }

        private fun cancelAction(context: Context): PendingIntent =
            PendingIntent.getBroadcast(
                context,
                0,
                Intent(context, StudioExportCancelReceiver::class.java),
                PendingIntent.FLAG_IMMUTABLE,
            )
    }
}

class StudioExportCancelReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        (context.applicationContext as CapApplication).services.studioExports.cancel()
    }
}
