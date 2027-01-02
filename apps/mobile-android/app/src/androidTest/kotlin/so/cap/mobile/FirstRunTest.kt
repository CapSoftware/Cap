package so.cap.mobile

import android.Manifest
import android.content.Intent
import android.os.Build
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.compose.ui.test.performClick
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import androidx.test.espresso.Espresso
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.filters.SdkSuppress
import androidx.test.platform.app.InstrumentationRegistry
import androidx.test.uiautomator.By
import androidx.test.uiautomator.UiDevice
import androidx.test.uiautomator.Until
import java.util.regex.Pattern
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import so.cap.kit.PermissionMemory
import so.cap.mobile.features.permissions.RuntimeAppPermission
import so.cap.mobile.services.ScreenRecordingService
import so.cap.mobile.services.ScreenRecordingState

@RunWith(AndroidJUnit4::class)
class FirstRunTest {
    @get:Rule(order = FreshAppState.OUTERMOST) val fresh = FreshAppState()
    @get:Rule val compose = createEmptyComposeRule()

    private val instrumentation = InstrumentationRegistry.getInstrumentation()
    private val device = UiDevice.getInstance(instrumentation)
    private val app = ApplicationProvider.getApplicationContext<DebugCapApplication>()
    private val fixture = "http://localhost:4310"
    private val session = "0f3a5c2e-6b4d-4a7f-9e1c-2d3b4a5c6d7e:user_richie"
    private val record = hasContentDescription("Start recording")
    private lateinit var scenario: ActivityScenario<MainActivity>

    @Before
    fun denyTheMicrophone() {
        app.deniedRuntimePermissions = setOf(RuntimeAppPermission.Microphone)
    }

    @After
    fun closeTheApp() {
        if (::scenario.isInitialized) scenario.close()
        app.deniedRuntimePermissions = emptySet()
    }

    private fun launchBeforeTheFirstRecording() {
        scenario =
            ActivityScenario.launch(
                Intent(app, MainActivity::class.java)
                    .putExtra(LaunchArguments.API_BASE_URL, fixture)
                    .putExtra(LaunchArguments.DEBUG_SESSION, session)
            )
        compose.waitForIdle()
        app.services.firstRun.setRecorded(false)
        scenario.recreate()
        compose.waitForIdle()
    }

    @Test
    fun aNewAccountOpensOnTheRecorderAndIsAskedForNothing() {
        launchBeforeTheFirstRecording()

        compose.onNode(record).assertIsDisplayed()
        for (permission in RuntimeAppPermission.entries) {
            compose.onNode(hasText(app.getString(permission.title))).assertDoesNotExist()
        }
    }

    @Test
    fun recordingAsksForTheMicrophoneFirstAndDismissingAsksNothingMore() {
        launchBeforeTheFirstRecording()

        compose.onNode(record).performClick()

        compose.onNode(hasText("Record your voice?")).assertIsDisplayed()
        compose
            .onNode(hasText("Without it Android records no sound at all, not even an app's own."))
            .assertIsDisplayed()
        compose.onNode(hasText("Allow microphone")).assertIsEnabled()
        compose.onNode(hasText("Not now")).assertIsEnabled()

        Espresso.pressBack()

        compose.onNode(hasText("Record your voice?")).assertDoesNotExist()
        compose.onNode(record).assertIsDisplayed()
        assertFalse(app.services.firstRun.hasRecorded())
        assertEquals(
            PermissionMemory.Fresh,
            app.services.firstRun.permissionMemory(Manifest.permission.RECORD_AUDIO),
        )
    }

    @Test
    fun aBlockedMicrophoneSaysWhereToTurnItOn() {
        app.services.firstRun.setPermissionMemory(
            Manifest.permission.RECORD_AUDIO,
            PermissionMemory.Blocked,
        )
        launchBeforeTheFirstRecording()

        compose.onNode(record).performClick()

        compose.onNode(hasText("Microphone is off for Cap")).assertIsDisplayed()
        compose.onNode(hasText("Open Settings")).assertIsEnabled()
        compose.onNode(hasText("Allow microphone")).assertDoesNotExist()
    }

    @Test
    fun backFromSettingsWithTheMicrophoneStillOffKeepsTheWayBackToThem() {
        goToSettingsForTheMicrophone()

        comeBackFromSettings()

        compose.onNode(hasText("Microphone is off for Cap")).assertIsDisplayed()
        compose.onNode(hasText("Open Settings")).assertIsEnabled()
        compose.onNode(hasText("Not now")).assertIsEnabled()
        compose.onNode(hasText("Allow microphone")).assertDoesNotExist()
    }

    @Test
    fun backFromSettingsWithTheMicrophoneOnCarriesOnRecording() {
        goToSettingsForTheMicrophone()

        app.deniedRuntimePermissions = emptySet()
        comeBackFromSettings()

        compose.onNode(hasText("Microphone is off for Cap")).assertDoesNotExist()
        assertNotNull(device.wait(Until.findObject(By.text(CONSENT)), WAIT_MILLIS))
    }

    private fun goToSettingsForTheMicrophone() {
        allowNotifications()
        app.services.firstRun.setPermissionMemory(
            Manifest.permission.RECORD_AUDIO,
            PermissionMemory.Blocked,
        )
        launchBeforeTheFirstRecording()
        compose.onNode(record).performClick()
        compose.onNode(hasText("Open Settings")).performClick()
        assertTrue(device.wait(Until.gone(By.pkg(app.packageName)), WAIT_MILLIS))
    }

    private fun comeBackFromSettings() {
        device.pressBack()
        assertTrue(device.wait(Until.hasObject(By.pkg(app.packageName)), WAIT_MILLIS))
        compose.waitForIdle()
    }

    @Test
    @SdkSuppress(minSdkVersion = Build.VERSION_CODES.TIRAMISU)
    fun notNowBringsTheNextQuestionIntoView() {
        app.deniedRuntimePermissions =
            setOf(RuntimeAppPermission.Microphone, RuntimeAppPermission.Notifications)
        launchBeforeTheFirstRecording()

        compose.onNode(record).performClick()
        compose.onNode(hasText("Not now")).performClick()

        compose.onNode(hasText("Record your voice?")).assertDoesNotExist()
        compose.onNode(hasText("Keep Stop within reach?")).assertIsDisplayed()
        compose.onNode(hasText("Allow notifications")).assertIsDisplayed()
    }

    @Test
    fun theFirstRecordingGoesStraightToAndroidsOwnQuestion() {
        allowNotifications()
        launchBeforeTheFirstRecording()
        compose.onNode(record).performClick()

        compose.onNode(hasText("Not now")).performClick()
        compose.onNode(hasText("Record your voice?")).assertDoesNotExist()

        assertNotNull(device.wait(Until.findObject(By.text(CONSENT)), WAIT_MILLIS))
        compose.onNode(hasText("Keep Cap on top while you record")).assertDoesNotExist()
        assertEquals(ScreenRecordingState.Idle, ScreenRecordingService.current.value)
    }

    @Test
    fun aRefusedMicrophoneIsNotAskedForAgainAndSaysThereIsNoSound() {
        allowNotifications()
        launchBeforeTheFirstRecording()
        compose.onNode(record).performClick()
        compose.onNode(hasText("Not now")).performClick()
        compose.waitForIdle()
        assertNotNull(device.wait(Until.findObject(By.text(CONSENT)), WAIT_MILLIS))
        device.pressBack()
        assertTrue(device.wait(Until.gone(By.text(CONSENT)), WAIT_MILLIS))

        compose.onNode(hasText("No sound")).assertIsDisplayed()
        compose.onNode(record).performClick()

        compose.onNode(hasText("Record your voice?")).assertDoesNotExist()
        assertNotNull(device.wait(Until.findObject(By.text(CONSENT)), WAIT_MILLIS))
        device.pressBack()
        assertTrue(device.wait(Until.gone(By.text(CONSENT)), WAIT_MILLIS))
        compose.onNode(hasContentDescription("Microphone")).performClick()
        compose.onNode(hasText("Record your voice?")).assertIsDisplayed()
    }

    private fun allowNotifications() {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) return
        instrumentation.uiAutomation.grantRuntimePermission(
            app.packageName,
            Manifest.permission.POST_NOTIFICATIONS,
        )
    }

    private companion object {
        const val WAIT_MILLIS = 10_000L
        val CONSENT: Pattern =
            Pattern.compile("Start( now| recording)?|Share screen|Next", Pattern.CASE_INSENSITIVE)
    }
}
