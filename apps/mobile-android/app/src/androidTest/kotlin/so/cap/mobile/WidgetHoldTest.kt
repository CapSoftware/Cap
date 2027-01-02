package so.cap.mobile

import android.content.ComponentName
import android.content.pm.PackageManager
import androidx.test.core.app.ApplicationProvider
import androidx.work.OneTimeWorkRequestBuilder
import androidx.work.WorkInfo
import androidx.work.WorkManager
import kotlin.time.Duration.Companion.seconds
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import so.cap.mobile.services.WidgetHold

class WidgetHoldTest {
    @get:Rule val fresh = FreshAppState()

    private val app = ApplicationProvider.getApplicationContext<CapApplication>()
    private val work = WorkManager.getInstance(app)
    private val receiver =
        ComponentName(app, "androidx.work.impl.background.systemalarm.RescheduleReceiver")

    @Test
    fun workThatEndsDoesNotTellLaunchersThatCapHasChanged() {
        WidgetHold.take(work)
        val upload = OneTimeWorkRequestBuilder<WidgetHold.Idle>().build()
        work.enqueue(upload).result.get()
        runBlocking {
            withTimeout(30.seconds) {
                work.getWorkInfoByIdFlow(upload.id).first { it?.state == WorkInfo.State.SUCCEEDED }
            }
        }
        // WorkManager tidies up after the work on the same queue, so this waits for it.
        work.pruneWork().result.get()
        assertEquals(
            PackageManager.COMPONENT_ENABLED_STATE_ENABLED,
            app.packageManager.getComponentEnabledSetting(receiver),
        )
    }
}
