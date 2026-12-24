package so.cap.mobile.services

import android.content.Context
import androidx.work.ExistingWorkPolicy
import androidx.work.OneTimeWorkRequestBuilder
import androidx.work.WorkManager
import androidx.work.Worker
import androidx.work.WorkerParameters
import java.time.Duration

/**
 * Work that is always still to come while Cap has a widget. WorkManager switches a receiver on with
 * the first upload and off after the last, Android then says that Cap has changed, and launchers
 * build its widgets again: blank for a moment, twice in every recording.
 */
internal object WidgetHold {
    private const val NAME = "widget-hold"
    private val NEVER = Duration.ofDays(3650)

    fun take(work: WorkManager) {
        val request = OneTimeWorkRequestBuilder<Idle>().setInitialDelay(NEVER).build()
        work.enqueueUniqueWork(NAME, ExistingWorkPolicy.KEEP, request)
    }

    fun drop(work: WorkManager) {
        work.cancelUniqueWork(NAME)
    }

    class Idle(context: Context, parameters: WorkerParameters) : Worker(context, parameters) {
        override fun doWork() = Result.success()
    }
}
