package so.cap.mobile

import android.Manifest
import android.app.Notification
import android.app.NotificationManager
import android.content.Intent
import android.os.Build
import android.os.ParcelFileDescriptor
import android.provider.Settings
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
import androidx.test.uiautomator.UiDevice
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

        val captured = awaiting {
            ScreenshotService.current.first { it is ScreenshotState.Captured }
        }
        val project = checkNotNull(projects.load((captured as ScreenshotState.Captured).id))
        assertEquals(device.displayWidth, project.width)
        assertTrue("${project.height}", project.height > device.displayHeight)
    }

    @Test
    fun cancellingLeavesNothingBehind() {
        startOverSettings()

        notice().actions.last().actionIntent.send()

        awaiting { ScreenshotService.current.first { it == ScreenshotState.Idle } }
        assertTrue(notifications.activeNotifications.isEmpty())
        assertEquals(emptyList<String>(), app.cacheDir.list().orEmpty().filter { "page" in it })
    }

    @Test
    fun turningThePhoneKeepsThePageSoFar() {
        startOverSettings()
        scroll()

        try {
            device.setOrientationLeft()
            val captured = awaiting {
                ScreenshotService.current.first { it is ScreenshotState.Captured }
            }
            val project = checkNotNull(projects.load((captured as ScreenshotState.Captured).id))
            assertTrue("${project.height}", project.height > project.width)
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
        awaiting { ScreenshotService.current.first { it == ScreenshotState.Scrolling } }

        val done = By.pkg(app.packageName).text("Done")
        compose.waitUntil(WAIT_MILLIS) { device.hasObject(done) }
        device.findObject(done).click()

        compose.waitUntil(WAIT_MILLIS) {
            compose.onAllNodes(hasTestTag("screenshot-editor")).fetchSemanticsNodes().isNotEmpty()
        }
        assertTrue(device.wait(Until.gone(By.text("Putting it together")), WAIT_MILLIS))
    }

    private fun startOverSettings() {
        overlay(allowed = false)
        start()
        app.startActivity(
            Intent(Settings.ACTION_SETTINGS)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TASK)
        )
        awaiting { ScreenshotService.current.first { it == ScreenshotState.Scrolling } }
        compose.waitUntil(WAIT_MILLIS) { notice().channelId == "captures" }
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
        compose.onNode(hasText("Whole page")).performClick()
        compose.onNode(hasContentDescription("Take a screenshot")).performClick()
        acceptCaptureConsent()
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

    private fun overlay(allowed: Boolean) {
        val mode = if (allowed) "allow" else "deny"
        ParcelFileDescriptor.AutoCloseInputStream(
                instrumentation.uiAutomation.executeShellCommand(
                    "appops set ${app.packageName} SYSTEM_ALERT_WINDOW $mode"
                )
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
        const val CHOICE_MILLIS = 3_000L
        val SINGLE_APP: Pattern =
            Pattern.compile("A single app|Share one app", Pattern.CASE_INSENSITIVE)
        val ENTIRE_SCREEN: Pattern =
            Pattern.compile("(Share )?(Entire|Full) screen", Pattern.CASE_INSENSITIVE)
        val START: Pattern =
            Pattern.compile("Start( now| recording)?|Share screen", Pattern.CASE_INSENSITIVE)
    }
}
