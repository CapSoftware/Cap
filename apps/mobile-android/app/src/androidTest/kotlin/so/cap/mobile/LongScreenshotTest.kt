package so.cap.mobile

import android.Manifest
import android.app.Notification
import android.app.NotificationManager
import android.content.Intent
import android.hardware.display.DisplayManager
import android.os.Build
import android.os.ParcelFileDescriptor
import android.provider.Settings
import android.view.Display
import android.view.WindowInsets
import android.view.WindowManager
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.compose.ui.test.performClick
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import androidx.test.uiautomator.By
import androidx.test.uiautomator.UiDevice
import androidx.test.uiautomator.Until
import java.io.File
import java.util.regex.Pattern
import kotlinx.coroutines.runBlocking
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import so.cap.kit.ScreenshotProject
import so.cap.mobile.services.ScreenshotService
import so.cap.mobile.services.ScreenshotState

/** Android's own settings are the page: they are on every phone and longer than its screen. */
@RunWith(AndroidJUnit4::class)
class LongScreenshotTest {
    @get:Rule(order = FreshAppState.OUTERMOST) val fresh = FreshAppState()
    @get:Rule val compose = createEmptyComposeRule()

    private val app = ApplicationProvider.getApplicationContext<CapApplication>()
    private val instrumentation = InstrumentationRegistry.getInstrumentation()
    private val device = UiDevice.getInstance(instrumentation)
    private val notifications = app.getSystemService(NotificationManager::class.java)
    private val projects = app.services.screenshotProjects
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
        projects.removeAll()
    }

    @After
    fun closeCap() {
        runBlocking { ScreenshotService.discard(app) }
        device.pressHome()
        app.services.capture.setMode("INSTANT")
        if (::scenario.isInitialized) scenario.close()
        relay.close()
        app.services.vault.clear()
        projects.removeAll()
    }

    @Test
    fun aScrolledPageBecomesOneTallScreenshot() {
        startOverSettings()

        scroll()
        notice().actions.first().actionIntent.send()

        val project = captured()
        assertEquals(device.displayWidth, project.width)
        assertTrue("${project.height}", project.height > device.displayHeight)
    }

    /** The notifications cover the page they are opened over, and must not take its place. */
    @Test
    fun finishingFromTheNotificationsKeepsThePageUnderThem() {
        startOverSettings()
        scroll()

        device.openNotification()
        checkNotNull(device.wait(Until.findObject(By.text("Done")), WAIT_MILLIS))
        device.waitForIdle()
        device.findObject(By.text("Done")).click()

        val project = captured()
        assertTrue("${project.height}", project.height > device.displayHeight)
    }

    @Test
    fun cancellingLeavesNothingBehind() {
        startOverSettings()

        notice().actions.last().actionIntent.send()

        awaiting { ScreenshotService.current.value == ScreenshotState.Idle }
        awaiting { notifications.activeNotifications.isEmpty() }
        assertEquals(emptyList<String>(), app.cacheDir.list().orEmpty().filter { "page" in it })
    }

    @Test
    fun cancellingDuringTheCountdownNeverStartsThePage() {
        app.services.settings.setRecordingCountdownSeconds(10)
        overlay(allowed = false)
        start()
        fun counting() =
            notifications.activeNotifications.firstOrNull {
                it.notification.extras.getCharSequence(Notification.EXTRA_TITLE) ==
                    "Taking a screenshot"
            }
        awaiting { counting() != null }

        checkNotNull(counting()).notification.actions.single().actionIntent.send()

        awaiting { ScreenshotService.current.value == ScreenshotState.Idle }
        awaiting { notifications.activeNotifications.isEmpty() }
        assertEquals(emptyList<String>(), app.cacheDir.list().orEmpty().filter { "page" in it })
    }

    @Test
    fun turningThePhoneKeepsThePageSoFar() {
        startOverSettings()
        scroll()

        try {
            device.setOrientationLeft()
            val project = captured()
            assertTrue("${project.height}", project.height > project.width)
        } finally {
            device.setOrientationNatural()
            device.unfreezeRotation()
        }
    }

    @Test
    fun turningTheScreenOffKeepsThePageSoFar() {
        startOverSettings()
        scroll()

        try {
            device.sleep()
            val project = captured()
            assertTrue("${project.height}", project.height > device.displayHeight)
        } finally {
            device.wakeUp()
            shell("wm dismiss-keyguard")
        }
    }

    @Test
    fun turningThePhoneBeforeItStartsTakesThePageThatWay() {
        overlay(allowed = false)
        start()
        openSettings()
        try {
            device.setOrientationLeft()
            awaiting { ScreenshotService.current.value == ScreenshotState.Scrolling }
            awaiting { notice().channelId == "captures" }

            notice().actions.first().actionIntent.send()

            assertEquals(device.displayWidth - besideThePage(), captured().width)
        } finally {
            device.setOrientationNatural()
            device.unfreezeRotation()
        }
    }

    @Test
    fun theControlOverTheAppFinishesInTheEditor() {
        overlay(allowed = true)
        start()
        device.pressHome()
        awaiting { ScreenshotService.current.value == ScreenshotState.Scrolling }

        val done = By.clickable(true).enabled(true).hasDescendant(By.text("Done"))
        awaiting { device.hasObject(done) }
        device.findObject(done).click()

        // Compose waits for a frame of any window it knows, and one that is closing never draws it.
        awaiting { device.hasObject(By.text("Share")) && !device.hasObject(By.text(JOINING)) }
        compose.onNode(hasTestTag("screenshot-editor")).assertExists()
    }

    /** The library is as white as the control, so only its button tells them apart. */
    @Test
    fun aPageTheColourOfTheControlIsTakenToItsVeryEnd() {
        overlay(allowed = true)
        start()
        app.startActivity(app.packageManager.getLaunchIntentForPackage(app.packageName))
        awaiting { device.hasObject(By.desc("Open the library")) }
        compose.onNode(hasContentDescription("Open the library")).performClick()
        awaiting { ScreenshotService.current.value == ScreenshotState.Scrolling }

        val done = By.clickable(true).enabled(true).hasDescendant(By.text("Done"))
        awaiting { device.hasObject(done) }
        device.findObject(done).click()

        val project = captured()
        assertTrue("${project.height}", project.height > device.displayHeight * 9 / 10)
    }

    private fun startOverSettings() {
        overlay(allowed = false)
        start()
        openSettings()
        awaiting { ScreenshotService.current.value == ScreenshotState.Scrolling }
        awaiting { notice().channelId == "captures" }
    }

    private fun openSettings() {
        app.startActivity(
            Intent(Settings.ACTION_SETTINGS)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TASK)
        )
    }

    private fun start() {
        scenario =
            ActivityScenario.launch(
                Intent(app, MainActivity::class.java)
                    .putExtra(LaunchArguments.API_BASE_URL, relay.origin)
                    .putExtra(
                        LaunchArguments.DEBUG_SESSION,
                        "0f3a5c2e-6b4d-4a7f-9e1c-2d3b4a5c6d7e:user_richie",
                    )
            )
        compose.onNode(hasContentDescription("Screenshot Mode")).performClick()
        compose.onNode(hasTestTag("screenshot-extent")).performClick()
        compose.onNode(hasTestTag("extent-page")).performClick()
        compose.onNode(hasContentDescription("Capture the whole page")).performClick()
        acceptCaptureConsent()
        awaiting { ScreenshotService.current.value != ScreenshotState.Idle }
    }

    private fun scroll() {
        val x = device.displayWidth / 2
        repeat(3) {
            device.swipe(x, device.displayHeight * 3 / 4, x, device.displayHeight * 2 / 5, 40)
        }
        device.waitForIdle()
    }

    private fun notice(): Notification =
        notifications.activeNotifications
            .map { it.notification }
            .single {
                it.extras.getCharSequence(Notification.EXTRA_TITLE) == "Scroll down the page"
            }

    /** What a cutout and the system's bars take from the sides, which is no part of a page. */
    private fun besideThePage(): Int {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.R) return 0
        val insets =
            app.createDisplayContext(
                    app.getSystemService(DisplayManager::class.java)
                        .getDisplay(Display.DEFAULT_DISPLAY)
                )
                .getSystemService(WindowManager::class.java)
                .maximumWindowMetrics
                .windowInsets
                .getInsets(WindowInsets.Type.systemBars() or WindowInsets.Type.displayCutout())
        return insets.left + insets.right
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

    /** Looks for the picture itself, because Cap can take note of a new one before this does. */
    private fun captured(): ScreenshotProject {
        val folder = File(app.noBackupFilesDir, "screenshots")
        fun project() = folder.list()?.singleOrNull()?.let(projects::load)
        awaiting { project() != null }
        return checkNotNull(project())
    }

    /** Through the rule, because the screens and windows of Cap stand still while it waits. */
    private fun awaiting(condition: () -> Boolean) = compose.waitUntil(WAIT_MILLIS, condition)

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
        const val JOINING = "Putting it together"
        const val CHOICE_MILLIS = 3_000L
        val SINGLE_APP: Pattern =
            Pattern.compile("A single app|Share one app", Pattern.CASE_INSENSITIVE)
        val ENTIRE_SCREEN: Pattern =
            Pattern.compile("(Share )?(Entire|Full) screen", Pattern.CASE_INSENSITIVE)
        val START: Pattern =
            Pattern.compile("Start( now| recording)?|Share screen", Pattern.CASE_INSENSITIVE)
    }
}
