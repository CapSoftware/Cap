package so.cap.mobile

import android.Manifest
import android.app.Notification
import android.app.NotificationManager
import android.content.Intent
import android.graphics.Bitmap
import android.net.Uri
import android.os.Build
import android.service.notification.StatusBarNotification
import androidx.compose.ui.test.IdlingResource
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.lifecycle.ViewModelProvider
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import androidx.test.uiautomator.By
import androidx.test.uiautomator.UiDevice
import androidx.test.uiautomator.Until
import java.io.File
import kotlin.time.Duration.Companion.days
import kotlin.time.Duration.Companion.minutes
import kotlinx.coroutines.runBlocking
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import so.cap.mobile.app.LiveKind
import so.cap.mobile.app.LivePhase
import so.cap.mobile.app.LiveState
import so.cap.mobile.app.SessionHolder
import so.cap.mobile.app.UploadPhase
import so.cap.mobile.app.UploadSource
import so.cap.mobile.app.capOnScreen

@RunWith(AndroidJUnit4::class)
class LiveUpdateShadeTest {
    @get:Rule(order = FreshAppState.OUTERMOST) val fresh = FreshAppState()
    @get:Rule val compose = createEmptyComposeRule()

    private val app = ApplicationProvider.getApplicationContext<CapApplication>()
    private val device = UiDevice.getInstance(InstrumentationRegistry.getInstrumentation())
    private val relay =
        FixtureRelay(
            InstrumentationRegistry.getArguments().getString("capFixtureUrl")
                ?: "http://localhost:4310"
        )
    private val richie = "0f3a5c2e-6b4d-4a7f-9e1c-2d3b4a5c6d7e:user_richie"
    private val picked = File(app.cacheDir, "Whiteboard.png")

    private var scenario: ActivityScenario<MainActivity>? = null
    private lateinit var sessions: SessionHolder

    @Before
    fun forgetEverything() {
        app.services.vault.clear()
        app.services.pendingUploads.removeAll()
        runBlocking { app.services.cache.removeAll() }
        app.getSystemService(NotificationManager::class.java).cancelAll()
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            InstrumentationRegistry.getInstrumentation()
                .uiAutomation
                .grantRuntimePermission(app.packageName, Manifest.permission.POST_NOTIFICATIONS)
        }
        val image = Bitmap.createBitmap(640, 480, Bitmap.Config.ARGB_8888)
        picked.outputStream().use { image.compress(Bitmap.CompressFormat.PNG, 100, it) }
        image.recycle()
    }

    @After
    fun closeTheApp() {
        device.pressBack()
        scenario?.close()
        relay.close()
        picked.delete()
        app.services.vault.clear()
        app.services.pendingUploads.removeAll()
        runBlocking { app.services.cache.removeAll() }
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

    private fun posted(tag: String): StatusBarNotification {
        val notifications = app.getSystemService(NotificationManager::class.java)
        // NotificationManager.notify only queues the post on the notification service's own
        // thread, so the notification can be missing from activeNotifications straight after it.
        await { notifications.activeNotifications.any { it.tag == tag } }
        return notifications.activeNotifications.single { it.tag == tag }
    }

    private fun enqueuePhoto() {
        scenario =
            ActivityScenario.launch<MainActivity>(
                    Intent(Intent.ACTION_MAIN)
                        .setClass(app, MainActivity::class.java)
                        .putExtra(LaunchArguments.API_BASE_URL, relay.origin)
                        .putExtra(LaunchArguments.DEBUG_SESSION, richie)
                )
                .onActivity { sessions = ViewModelProvider(it)[SessionHolder::class.java] }
        await { sessions.session != null }
        compose.waitForIdle()
        val uploads = app.services.uploadCenter
        checkNotNull(scenario).onActivity {
            uploads.enqueue(Uri.fromFile(picked), UploadSource.Files, folderId = null)
        }
    }

    @Test
    fun onlyTheUnsavedPreparationGetsAnExpiryBeforeWorkerHandoff() {
        val hold = FixtureRelay.Hold()
        relay.uploadHold = hold
        val capId = "cap_persisted"
        val saved = "cap_saved"
        val notifications = app.services.notifications
        fun upload(state: LiveState) =
            notifications.upload("Photo", LiveKind.Image, state, stale = false)

        try {
            enqueuePhoto()
            await { hold.isHolding }
            val job = checkNotNull(app.services.uploadCenter.visibleJob)
            val notice = posted(job.id)
            assertTrue(notice.isOngoing)
            assertEquals(10.minutes.inWholeMilliseconds, notice.notification.timeoutAfter)

            val savedNotification = upload(LiveState(LivePhase.Preparing, capId = capId))
            val activeNotification = upload(LiveState(LivePhase.Uploading, 0.3, capId = capId))
            assertEquals(0L, savedNotification.timeoutAfter)
            assertEquals(0L, activeNotification.timeoutAfter)
            notifications.post(saved, savedNotification)
            notifications.post(capId, activeNotification)
            // API 37's NotificationManagerService.fixNotification gives every notification
            // without a timeout its 3-day NOTIFICATION_TTL.
            for (tag in listOf(saved, capId)) {
                val timeout = posted(tag).notification.timeoutAfter
                if (Build.VERSION.SDK_INT < 37) {
                    assertEquals(0L, timeout)
                } else {
                    assertTrue(timeout == 0L || timeout == 3.days.inWholeMilliseconds)
                }
            }

            hold.release()
            await { job.phase is UploadPhase.Done }
            val manager = app.getSystemService(NotificationManager::class.java)
            await { manager.activeNotifications.none { it.tag == job.id } }
            assertTrue(posted(saved).isOngoing)
            assertTrue(posted(capId).isOngoing)
        } finally {
            hold.release()
            relay.uploadHold = null
            notifications.cancel(saved)
            notifications.cancel(capId)
        }
    }

    @Test
    fun anUploadThatFinishesOutsideCapSaysReadyToShareInTheShade() {
        val hold = FixtureRelay.Hold()
        relay.uploadHold = hold
        enqueuePhoto()
        await { hold.isHolding }
        device.pressHome()
        await { !app.capOnScreen() }
        hold.release()
        relay.uploadHold = null
        val uploads = app.services.uploadCenter
        await { uploads.visibleJob?.phase is UploadPhase.Done }

        val capId = checkNotNull(uploads.visibleJob?.capId)
        val posted = posted(capId)
        val extras = posted.notification.extras
        assertEquals("Whiteboard", extras.getString(Notification.EXTRA_TITLE))
        assertEquals("Ready to share", extras.getCharSequence(Notification.EXTRA_TEXT).toString())
        device.openNotification()
        assertNotNull(device.wait(Until.findObject(By.text("Ready to share")), SHADE_OPENS))
        assertNotNull(device.findObject(By.text("Whiteboard")))
    }

    @Test
    fun anActiveCopiedUploadShowsItsPercentBodyAndActionsInTheShade() {
        val capId = "cap_uploading"
        app.services.notifications.post(
            capId,
            app.services.notifications.upload(
                "Checkout bug repro",
                LiveKind.Recording,
                LiveState(
                    LivePhase.Uploading,
                    0.64,
                    capId = capId,
                    shareUrl = "https://cap.so/s/$capId",
                    linkCopied = true,
                ),
                stale = false,
            ),
        )

        val posted = posted(capId)
        assertEquals(
            "Checkout bug repro",
            posted.notification.extras.getString(Notification.EXTRA_TITLE),
        )
        assertEquals(
            "64% uploaded, link copied",
            posted.notification.extras.getCharSequence(Notification.EXTRA_TEXT).toString(),
        )
        assertEquals(
            listOf("Share", "Cancel upload"),
            posted.notification.actions?.map { it.title.toString() },
        )

        device.openNotification()
        // Android unfolds only the first notice, and a phone that has just started has its own
        // there.
        val title = By.text("Checkout bug repro")
        assertNotNull(device.wait(Until.findObject(title), SHADE_OPENS))
        if (device.findObject(By.text("Cancel upload")) == null) {
            device
                .findObject(By.res(NOTIFICATION_ROW).hasDescendant(title))
                ?.findObject(By.res(EXPAND_BUTTON))
                ?.click()
        }
        val body = "64% uploaded, link copied"
        assertNotNull(device.wait(Until.findObject(By.text(body)), SHADE_OPENS))
        assertNotNull(device.wait(Until.findObject(By.text("Share")), SHADE_OPENS))
        assertNotNull(device.wait(Until.findObject(By.text("Cancel upload")), SHADE_OPENS))
    }

    @Test
    fun capsThatFinishTogetherAreCountedAndNamedOnce() {
        val notifications = app.services.notifications
        val names = listOf("London", "Miami", "Monaco", "Oslo")
        for (name in names) {
            notifications.post(
                name,
                notifications.upload(
                    name,
                    LiveKind.Video,
                    LiveState(LivePhase.Done),
                    stale = false,
                ),
            )
        }

        fun words(notice: StatusBarNotification, key: String) =
            notice.notification.extras.getCharSequence(key)?.toString()
        val manager = app.getSystemService(NotificationManager::class.java)
        fun together() =
            manager.activeNotifications.firstOrNull {
                it.notification.flags and Notification.FLAG_GROUP_SUMMARY != 0
            }
        await { together()?.let { words(it, Notification.EXTRA_TITLE) } == "4 Caps ready" }
        assertEquals(
            "Oslo, Monaco, Miami, London",
            words(checkNotNull(together()), Notification.EXTRA_TEXT),
        )
        await {
            manager.activeNotifications.count {
                it.tag in names &&
                    words(it, Notification.EXTRA_TEXT) == null &&
                    words(it, Notification.EXTRA_SUB_TEXT) == "Ready to share"
            } == names.size
        }

        names.drop(1).forEach(notifications::cancel)
        await {
            manager.activeNotifications.singleOrNull()?.let {
                words(it, Notification.EXTRA_TEXT)
            } == "Ready to share"
        }
        assertEquals("London", words(posted("London"), Notification.EXTRA_TITLE))
    }

    @Test
    fun aStudioRecordingCountsAsReadyBesideAFinishedUpload() {
        val notifications = app.services.notifications
        notifications.post(
            "Berlin",
            notifications.upload(
                "Berlin",
                LiveKind.Video,
                LiveState(LivePhase.Done),
                stale = false,
            ),
        )
        notifications.post(
            "Lisbon",
            notifications.studioSaved("project", "Lisbon", picture = null, loud = false),
        )

        val manager = app.getSystemService(NotificationManager::class.java)
        await {
            manager.activeNotifications.any {
                it.notification.flags and Notification.FLAG_GROUP_SUMMARY != 0 &&
                    it.notification.extras.getString(Notification.EXTRA_TITLE) == "2 Caps ready"
            }
        }
        await {
            manager.activeNotifications.any {
                it.tag == "Lisbon" &&
                    it.notification.extras.getString(Notification.EXTRA_SUB_TEXT) == "Ready to edit"
            }
        }
    }

    @Test
    fun aLoomImportOffersShareButNoCancelItCannotKeep() {
        val capId = "cap_importing"
        val notification =
            app.services.notifications.upload(
                "Demo",
                LiveKind.Loom,
                LiveState(
                    LivePhase.Importing,
                    0.4,
                    capId = capId,
                    shareUrl = "https://cap.so/s/$capId",
                ),
                stale = false,
            )

        assertEquals(listOf("Share"), notification.actions?.map { it.title.toString() })
    }

    private companion object {
        const val SHADE_OPENS = 5_000L
        const val NOTIFICATION_ROW = "com.android.systemui:id/expandableNotificationRow"
        const val EXPAND_BUTTON = "android:id/expand_button"
    }
}
