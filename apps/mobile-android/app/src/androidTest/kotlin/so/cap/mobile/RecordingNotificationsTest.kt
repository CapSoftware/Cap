package so.cap.mobile

import android.Manifest
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Build
import android.os.Process
import androidx.compose.ui.test.IdlingResource
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isEnabled
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.compose.ui.test.performClick
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import androidx.test.uiautomator.By
import androidx.test.uiautomator.BySelector
import androidx.test.uiautomator.UiDevice
import androidx.test.uiautomator.Until
import java.util.regex.Pattern
import kotlinx.coroutines.runBlocking
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import so.cap.mobile.app.LiveKind
import so.cap.mobile.app.LivePhase
import so.cap.mobile.app.LiveState
import so.cap.mobile.app.Notifications

@RunWith(AndroidJUnit4::class)
class RecordingNotificationsTest {
    @get:Rule(order = FreshAppState.OUTERMOST) val fresh = FreshAppState()
    @get:Rule val compose = createEmptyComposeRule()

    private val app = ApplicationProvider.getApplicationContext<CapApplication>()
    private val instrumentation = InstrumentationRegistry.getInstrumentation()
    private val relay =
        FixtureRelay(
            InstrumentationRegistry.getArguments().getString("capFixtureUrl")
                ?: "http://localhost:4310"
        )
    private val device = UiDevice.getInstance(instrumentation)
    private lateinit var scenario: ActivityScenario<MainActivity>

    @Before
    fun openTheRecorderWithoutNotifications() {
        assumeTrue(Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU)
        app.preselectCameraSource()
        recordWithoutTheOverlay(app)
        val automation = instrumentation.uiAutomation
        automation.grantRuntimePermission(app.packageName, Manifest.permission.CAMERA)
        automation.grantRuntimePermission(app.packageName, Manifest.permission.RECORD_AUDIO)
        // A plain revoke kills the app's process, which is also the test's.
        automation.adoptShellPermissionIdentity()
        try {
            val permissions = app.getSystemService("permission")
            permissions.javaClass
                .getMethod(
                    "revokePostNotificationPermissionWithoutKillForTest",
                    String::class.java,
                    Int::class.javaPrimitiveType,
                )
                .invoke(permissions, app.packageName, Process.myUid() / PER_USER_RANGE)
        } finally {
            automation.dropShellPermissionIdentity()
        }
        assertEquals(
            PackageManager.PERMISSION_DENIED,
            app.checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS),
        )
        runBlocking { app.services.discardUnfinishedRecordings() }
        relay.createsRecordings = true
        scenario =
            ActivityScenario.launch(
                Intent(app, MainActivity::class.java)
                    .putExtra(LaunchArguments.API_BASE_URL, relay.origin)
                    .putExtra(
                        LaunchArguments.DEBUG_SESSION,
                        "0f3a5c2e-6b4d-4a7f-9e1c-2d3b4a5c6d7e:user_richie",
                    )
            )
    }

    @After
    fun closeTheApp() {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) return
        scenario.close()
        relay.close()
        runBlocking { app.services.discardUnfinishedRecordings() }
        app.services.vault.clear()
        instrumentation.uiAutomation.grantRuntimePermission(
            app.packageName,
            Manifest.permission.POST_NOTIFICATIONS,
        )
    }

    @Test
    fun recordingAndPausedNotificationsUseTheDesignedCopyAndActions() {
        val notifications = app.services.notifications
        val active = notifications.recording(0, withCamera = false, stopping = false)
        assertEquals(
            "Your link is ready when you stop",
            active.extras.getCharSequence(android.app.Notification.EXTRA_TEXT).toString(),
        )
        assertEquals(listOf("Pause", "Stop"), active.actions?.map { it.title.toString() })

        val paused = notifications.recording(0, withCamera = false, stopping = false, paused = true)
        assertEquals(
            "Paused. Nothing is being recorded.",
            paused.extras.getCharSequence(android.app.Notification.EXTRA_TEXT).toString(),
        )
        assertEquals(listOf("Resume", "Stop"), paused.actions?.map { it.title.toString() })

        val timed =
            notifications.recording(
                0,
                withCamera = false,
                stopping = false,
                paused = true,
                pausedAtMillis = 84_000,
            )
        assertEquals(
            "Paused at 01:24. Nothing is being recorded.",
            timed.extras.getCharSequence(android.app.Notification.EXTRA_TEXT).toString(),
        )
    }

    @Test
    fun aLiveCaptureIsNeverBundledWithFinishedUploads() {
        val notifications = app.services.notifications
        fun upload(phase: LivePhase) =
            notifications.upload("Demo", LiveKind.Recording, LiveState(phase), stale = false)
        val live = notifications.recording(0, withCamera = false, stopping = false).group
        assertNotNull(live)
        assertEquals(live, upload(LivePhase.Uploading).group)
        assertEquals(Notifications.FINISHED, upload(LivePhase.Done).group)
    }

    @Test
    fun closingTheRecorderAfterARecordingAsksForNotifications() {
        recordWithTheCamera()
        assertFalse(device.hasObject(permissionDialog))

        compose.onNode(hasContentDescription("Close")).performClick()

        compose.waitUntil(UI_TIMEOUT) {
            compose
                .onAllNodes(hasText(app.getString(R.string.permission_notifications_title)))
                .fetchSemanticsNodes()
                .isNotEmpty()
        }
        assertFalse(device.hasObject(permissionDialog))

        compose.onNode(hasText("Allow notifications")).performClick()

        assertTrue(device.wait(Until.hasObject(permissionDialog), DIALOG_TIMEOUT))
        device.pressBack()
    }

    @Test
    fun turningNotificationsDownIsRememberedAfterTheNextRecording() {
        val question = hasText("Keep Stop within reach?")
        recordWithTheCamera()
        compose.onNode(hasContentDescription("Close")).performClick()
        compose.waitUntil(UI_TIMEOUT) {
            compose.onAllNodes(question).fetchSemanticsNodes().isNotEmpty()
        }
        compose.onNode(hasText("Not now")).performClick()
        compose.waitUntil(UI_TIMEOUT) {
            compose.onAllNodes(question).fetchSemanticsNodes().isEmpty()
        }

        recordWithTheCamera()
        compose.onNode(hasContentDescription("Close")).performClick()
        compose.waitUntil(UI_TIMEOUT) {
            compose.onAllNodes(start).fetchSemanticsNodes().isNotEmpty()
        }

        compose.onNode(question).assertDoesNotExist()
    }

    private val start = hasContentDescription("Start recording") and isEnabled()

    private fun recordWithTheCamera() {
        val before = app.services.recordingUploads.jobs.map { it.id }.toSet()
        compose.waitUntil(UI_TIMEOUT) {
            compose.onAllNodes(start).fetchSemanticsNodes().isNotEmpty()
        }
        compose.onNode(start).performClick()
        await {
            app.services.recordingUploads.jobs.any {
                it.id !in before && (it.recordedDuration ?: 0.0) >= 2.0
            }
        }
        compose.onNode(hasContentDescription("Stop recording")).performClick()
        compose.waitUntil(UI_TIMEOUT) {
            compose.onAllNodes(hasTestTag("afterRecordAnother")).fetchSemanticsNodes().isNotEmpty()
        }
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

    private companion object {
        val permissionDialog: BySelector = By.pkg(Pattern.compile(".*permissioncontroller"))
        const val DIALOG_TIMEOUT = 5_000L
        const val PER_USER_RANGE = 100_000
        const val UI_TIMEOUT = 15_000L
    }
}
