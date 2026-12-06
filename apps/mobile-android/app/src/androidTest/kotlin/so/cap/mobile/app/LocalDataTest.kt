package so.cap.mobile.app

import android.Manifest
import android.app.Notification
import android.app.NotificationManager
import android.os.Build
import androidx.compose.ui.test.IdlingResource
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import kotlinx.coroutines.runBlocking
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import so.cap.mobile.CapApplication
import so.cap.mobile.FreshAppState

@RunWith(AndroidJUnit4::class)
class LocalDataTest {
    @get:Rule(order = FreshAppState.OUTERMOST) val fresh = FreshAppState()
    @get:Rule val compose = createEmptyComposeRule()

    private val app = ApplicationProvider.getApplicationContext<CapApplication>()
    private val manager = app.getSystemService(NotificationManager::class.java)

    @Before
    fun allowNotifications() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            InstrumentationRegistry.getInstrumentation()
                .uiAutomation
                .grantRuntimePermission(app.packageName, Manifest.permission.POST_NOTIFICATIONS)
        }
        manager.cancelAll()
    }

    @After
    fun removeNotifications() {
        manager.cancelAll()
    }

    private fun await(signal: () -> Boolean) {
        val resource =
            object : IdlingResource {
                override val isIdleNow: Boolean
                    get() = signal()
            }
        compose.registerIdlingResource(resource)
        try {
            compose.waitForIdle()
        } finally {
            compose.unregisterIdlingResource(resource)
        }
    }

    private fun postedTags() =
        manager.activeNotifications
            .filter { it.notification.flags and Notification.FLAG_GROUP_SUMMARY == 0 }
            .map { it.tag }
            .sortedWith(nullsFirst(naturalOrder()))

    @Test
    fun removingLocalDataTakesDownEveryNotificationTheAppPosted() {
        val notifications = app.services.notifications
        fun upload(title: String) =
            notifications.upload(title, LiveKind.Video, LiveState(LivePhase.Done), stale = false)
        notifications.post("cap_ready", upload("Video from Photos"))
        notifications.post("cap_loom", upload("Loom import"))
        await { postedTags().containsAll(listOf("cap_loom", "cap_ready")) }

        runBlocking { app.services.removeLocalData() }
        // The notification service applies posts and cancels in order, so once this one shows,
        // any cancel asked for before it has been applied.
        notifications.post("cap_after", upload("Posted after"))
        await { "cap_after" in postedTags() }

        assertEquals(listOf("cap_after"), postedTags())
    }
}
