package so.cap.mobile

import android.Manifest
import android.app.Notification
import android.app.NotificationManager
import android.content.Intent
import android.os.Build
import android.os.ParcelFileDescriptor
import android.provider.MediaStore
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.compose.ui.test.performClick
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import androidx.test.uiautomator.By
import androidx.test.uiautomator.BySelector
import androidx.test.uiautomator.UiDevice
import androidx.test.uiautomator.UiObject2
import androidx.test.uiautomator.Until
import java.util.regex.Pattern
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import so.cap.mobile.app.capOnScreen
import so.cap.mobile.services.LiveRecordings
import so.cap.mobile.services.ScreenRecordingService
import so.cap.mobile.services.ScreenRecordingState
import so.cap.mobile.services.ScreenshotService
import so.cap.mobile.services.ScreenshotState
import so.cap.mobile.services.StudioRecordingService
import so.cap.mobile.services.StudioRecordingState

@RunWith(AndroidJUnit4::class)
class CaptureCardTest {
    @get:Rule(order = FreshAppState.OUTERMOST) val fresh = FreshAppState()
    @get:Rule val compose = createEmptyComposeRule()

    private val app = ApplicationProvider.getApplicationContext<CapApplication>()
    private val instrumentation = InstrumentationRegistry.getInstrumentation()
    private val device = UiDevice.getInstance(instrumentation)
    private val notifications = app.getSystemService(NotificationManager::class.java)
    private val relay =
        FixtureRelay(
            InstrumentationRegistry.getArguments().getString("capFixtureUrl")
                ?: "http://localhost:4310"
        )
    private lateinit var scenario: ActivityScenario<MainActivity>

    @Before
    fun openCap() {
        val automation = instrumentation.uiAutomation
        automation.grantRuntimePermission(app.packageName, Manifest.permission.CAMERA)
        automation.grantRuntimePermission(app.packageName, Manifest.permission.RECORD_AUDIO)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            automation.grantRuntimePermission(
                app.packageName,
                Manifest.permission.POST_NOTIFICATIONS,
            )
        }
        relay.createsRecordings = true
        app.services.screenshotProjects.removeAll()
        // The card gives people who ask for it more time, and a busy machine needs it too.
        shell("settings put secure $TIME_TO_ACT 60000")
    }

    @After
    fun closeCap() {
        shell("settings delete secure $TIME_TO_ACT")
        ScreenRecordingService.stop(app)
        awaiting { ScreenRecordingService.current.first { it == ScreenRecordingState.Idle } }
        runBlocking { app.services.captureCards.dismiss() }
        app.services.capture.setMode("INSTANT")
        if (::scenario.isInitialized) scenario.close()
        relay.close()
        app.services.vault.clear()
        app.services.screenshotProjects.removeAll()
        app.services.studioProjects.removeAll()
    }

    @Test
    fun aScreenshotLeavesACardThatSavesThePicture() {
        overlay(allowed = true)
        val before = publicImages().size
        takeScreenshot()

        card("Share")
        card("Copy")
        card("Save").click()

        gone(By.desc(EDIT))
        assertEquals(before + 1, publicImages().size)
        val name = publicImages().last()
        assertTrue(name, name.matches(Regex("""Screenshot_\d{8}-\d{6}( \(\d+\))?\.png""")))
        assertEquals(ScreenshotState.Idle, ScreenshotService.current.value)
    }

    @Test
    fun thePictureOnTheCardOpensTheEditor() {
        overlay(allowed = true)
        takeScreenshot()

        shown(By.desc(EDIT)).click()

        compose.waitUntil(WAIT_MILLIS) {
            compose.onAllNodes(hasTestTag("screenshot-editor")).fetchSemanticsNodes().isNotEmpty()
        }
    }

    @Test
    fun openingCapInsteadTakesTheCardAway() {
        overlay(allowed = true)
        takeScreenshot()
        shown(By.desc(EDIT))

        app.startActivity(app.packageManager.getLaunchIntentForPackage(app.packageName))

        gone(By.desc(EDIT))
        compose.waitUntil(WAIT_MILLIS) {
            compose.onAllNodes(hasTestTag("screenshot-editor")).fetchSemanticsNodes().isNotEmpty()
        }
    }

    @Test
    fun draggingTheCardAwayDismissesIt() {
        overlay(allowed = true)
        takeScreenshot()

        val share = card("Share").visibleCenter
        device.swipe(share.x, share.y, device.displayWidth - 1, share.y + 20, 100)

        gone(By.desc(EDIT))
        awaiting { ScreenshotService.current.first { it == ScreenshotState.Idle } }
    }

    @Test
    fun aScreenshotIsANotificationWithTheSameActionsWithoutTheOverlay() {
        overlay(allowed = false)
        val before = publicImages().size
        takeScreenshot()

        val notice = posted("Your screenshot is ready")
        assertEquals(listOf("Share", "Copy", "Save"), notice.actions.map { it.title.toString() })
        assertEquals(
            NotificationManager.IMPORTANCE_HIGH,
            notifications.getNotificationChannel(notice.channelId).importance,
        )

        notice.actions.last().actionIntent.send()
        posted("Saved to Pictures/Cap")
        assertEquals(before + 1, publicImages().size)
    }

    @Test
    fun aRecordingLeavesACardThatOpensIt() {
        overlay(allowed = true)
        record()

        card("Link copied")
        shown(By.text(LENGTH))
        card("Open").click()

        assertTrue(device.wait(Until.hasObject(By.pkg(app.packageName).depth(0)), WAIT_MILLIS))
        gone(By.text("Link copied"))
    }

    @Test
    fun aRecordingIsANotificationWithTheSameActionsWithoutTheOverlay() {
        recordWithoutTheOverlay(app)
        record()

        val notice = posted("Link copied")
        assertEquals(listOf("Open", "Share"), notice.actions.map { it.title.toString() })
    }

    @Test
    fun aLinkThatComesLateIsSaidOnTheCard() {
        overlay(allowed = true)
        val link = FixtureRelay.Hold().also { relay.recordingHold = it }
        record()
        card("Saved on this phone")

        link.release()

        card("Link copied")
        card("Share")
    }

    @Test
    fun aLinkThatComesLateIsSaidInTheNotification() {
        recordWithoutTheOverlay(app)
        val link = FixtureRelay.Hold().also { relay.recordingHold = it }
        record()
        assertEquals(1, posted("Saved on this phone").actions.size)

        link.release()

        assertEquals(2, posted("Link copied").actions.size)
    }

    @Test
    fun aStudioRecordingHasOneNoticeThatTurnsIntoItsPicture() {
        recordWithoutTheOverlay(app)
        app.services.capture.setMode("STUDIO")
        launchCap()
        compose.onNode(hasContentDescription("Start recording")).performClick()
        acceptCaptureConsent()
        awaiting { StudioRecordingService.current.first { it is StudioRecordingState.Recording } }
        device.pressHome()
        compose.waitUntil(WAIT_MILLIS) { !app.capOnScreen() && shownNotices().size == 1 }
        val running = shownNotices().single().id

        val live = checkNotNull(LiveRecordings.current.value)
        awaiting { snapshotFlow { live.transfer.recordedBytes }.first { it > A_FRAGMENT } }
        StudioRecordingService.stop(app)

        assertTrue(posted("Ready to edit").extras.containsKey(Notification.EXTRA_PICTURE))
        assertEquals(running, shownNotices().single().id)
        val saved = StudioRecordingService.current.value as StudioRecordingState.Saved
        StudioRecordingService.opened(app, saved.projectId)
        compose.waitUntil(WAIT_MILLIS) { shownNotices().isEmpty() }
    }

    private fun shownNotices() =
        notifications.activeNotifications.filter {
            it.notification.flags and Notification.FLAG_GROUP_SUMMARY == 0
        }

    private fun card(text: String) = shown(By.pkg(app.packageName).text(text))

    /** The compose rule's clock drives the card too, so it has to be what waits for it. */
    private fun shown(what: BySelector): UiObject2 {
        compose.waitUntil(WAIT_MILLIS) { device.hasObject(what) }
        return checkNotNull(device.findObject(what))
    }

    private fun gone(what: BySelector) = compose.waitUntil(WAIT_MILLIS) { !device.hasObject(what) }

    private fun posted(text: String): Notification {
        compose.waitUntil(WAIT_MILLIS) { said(text) != null }
        return checkNotNull(said(text))
    }

    private fun said(text: String): Notification? =
        notifications.activeNotifications
            .map { it.notification }
            .firstOrNull {
                it.channelId == "captures" &&
                    listOf(Notification.EXTRA_TITLE, Notification.EXTRA_TEXT).any { key ->
                        it.extras.getCharSequence(key)?.endsWith(text) == true
                    }
            }

    private fun launchCap() {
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

    private fun takeScreenshot() {
        launchCap()
        compose.onNode(hasContentDescription("Screenshot Mode")).performClick()
        compose.onNode(hasContentDescription("Take a screenshot")).performClick()
        acceptCaptureConsent()
        awaiting { ScreenshotService.current.first { it is ScreenshotState.Captured } }
    }

    private fun record() {
        launchCap()
        compose.onNode(hasTestTag("recording-source")).performClick()
        compose.onNode(hasText("Screen") and hasTestTag("source-SCREEN")).performClick()
        compose.onNode(hasContentDescription("Start recording")).performClick()
        acceptCaptureConsent()
        awaiting { ScreenRecordingService.current.first { it is ScreenRecordingState.Recording } }
        device.pressHome()
        compose.waitUntil(WAIT_MILLIS) {
            app.services.recordingUploads.jobs.any { (it.recordedDuration ?: 0.0) >= 1.0 }
        }
        ScreenRecordingService.stop(app)
        awaiting { ScreenRecordingService.current.first { it == ScreenRecordingState.Idle } }
    }

    private fun publicImages(): List<String> =
        checkNotNull(
                app.contentResolver.query(
                    MediaStore.Images.Media.getContentUri(MediaStore.VOLUME_EXTERNAL),
                    arrayOf(MediaStore.MediaColumns.DISPLAY_NAME),
                    "${MediaStore.MediaColumns.OWNER_PACKAGE_NAME} = ?",
                    arrayOf(app.packageName),
                    MediaStore.MediaColumns._ID,
                )
            )
            .use { rows ->
                List(rows.count) {
                    rows.moveToPosition(it)
                    rows.getString(0)
                }
            }

    private fun overlay(allowed: Boolean) {
        val mode = if (allowed) "allow" else "deny"
        shell("appops set ${app.packageName} SYSTEM_ALERT_WINDOW $mode")
    }

    private fun shell(command: String) {
        ParcelFileDescriptor.AutoCloseInputStream(
                instrumentation.uiAutomation.executeShellCommand(command)
            )
            .use { it.readBytes() }
    }

    private fun <T> awaiting(work: suspend () -> T): T = runBlocking {
        withTimeout(WAIT_MILLIS) { work() }
    }

    private fun acceptCaptureConsent() {
        val singleApp = device.wait(Until.findObject(By.text(SINGLE_APP)), CHOICE_MILLIS)
        if (singleApp != null) {
            singleApp.click()
            device.wait(Until.findObject(By.text(ENTIRE_SCREEN)), WAIT_MILLIS)?.click()
        }
        checkNotNull(device.wait(Until.findObject(By.text(START)), WAIT_MILLIS)).click()
    }

    private companion object {
        const val WAIT_MILLIS = 20_000L
        const val A_FRAGMENT = 4_000L
        const val TIME_TO_ACT = "accessibility_interactive_ui_timeout_ms"
        const val CHOICE_MILLIS = 3_000L
        const val EDIT = "Edit the screenshot"
        val LENGTH: Pattern = Pattern.compile("0:\\d\\d")
        val SINGLE_APP: Pattern =
            Pattern.compile("A single app|Share one app", Pattern.CASE_INSENSITIVE)
        val ENTIRE_SCREEN: Pattern =
            Pattern.compile("(Share )?(Entire|Full) screen", Pattern.CASE_INSENSITIVE)
        val START: Pattern =
            Pattern.compile("Start( now| recording)?|Share screen", Pattern.CASE_INSENSITIVE)
    }
}
