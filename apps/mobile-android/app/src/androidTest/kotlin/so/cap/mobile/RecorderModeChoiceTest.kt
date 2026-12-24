package so.cap.mobile

import android.Manifest
import android.content.Intent
import android.os.Build
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import androidx.test.uiautomator.By
import androidx.test.uiautomator.UiDevice
import androidx.test.uiautomator.Until
import java.util.regex.Pattern
import kotlinx.coroutines.runBlocking
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import so.cap.kit.PermissionMemory
import so.cap.mobile.features.permissions.RuntimeAppPermission
import so.cap.mobile.services.SharedScreen

@RunWith(AndroidJUnit4::class)
class RecorderModeChoiceTest {
    @get:Rule(order = FreshAppState.OUTERMOST) val fresh = FreshAppState()
    @get:Rule val compose = createEmptyComposeRule()

    private val app = ApplicationProvider.getApplicationContext<DebugCapApplication>()
    private lateinit var scenario: ActivityScenario<MainActivity>

    @After
    fun closeTheApp() {
        if (::scenario.isInitialized) scenario.close()
        app.deniedRuntimePermissions = emptySet()
        app.services.vault.clear()
    }

    @Test
    fun choosingScreenInThePickerIsKeptForWidgetStarts() {
        app.preselectCameraSource()
        val automation = InstrumentationRegistry.getInstrumentation().uiAutomation
        automation.grantRuntimePermission(app.packageName, Manifest.permission.CAMERA)
        automation.grantRuntimePermission(app.packageName, Manifest.permission.RECORD_AUDIO)
        launch()
        compose.waitUntil(UI_TIMEOUT) {
            compose.onAllNodes(hasTestTag("recording-source")).fetchSemanticsNodes().isNotEmpty()
        }

        compose.onNode(hasTestTag("recording-source")).performClick()
        compose.onNode(hasText("Screen") and hasTestTag("source-SCREEN")).performClick()

        compose.waitUntil(UI_TIMEOUT) { savedInstantMode() == "SCREEN" }
    }

    @Test
    fun usingTheScreenInsteadOfABlockedCameraIsKeptForWidgetStarts() {
        app.preselectCameraSource()
        app.deniedRuntimePermissions = setOf(RuntimeAppPermission.Camera)
        launch()
        compose.waitUntil(UI_TIMEOUT) {
            compose.onAllNodes(hasText("Not now")).fetchSemanticsNodes().isNotEmpty()
        }
        compose.onNode(hasText("Not now")).performClick()
        compose.waitUntil(UI_TIMEOUT) {
            compose.onAllNodes(hasText("Use screen")).fetchSemanticsNodes().isNotEmpty()
        }

        compose.onNode(hasText("Use screen")).performScrollTo().performClick()

        compose.waitUntil(UI_TIMEOUT) { savedInstantMode() == "SCREEN" }
    }

    @Test
    fun allowingTheCameraInScreenModeMakesItAvailableForCameraRecordings() {
        app.preselectCameraSource()
        val automation = InstrumentationRegistry.getInstrumentation().uiAutomation
        automation.grantRuntimePermission(app.packageName, Manifest.permission.CAMERA)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            automation.grantRuntimePermission(
                app.packageName,
                Manifest.permission.POST_NOTIFICATIONS,
            )
        }
        app.deniedRuntimePermissions = setOf(RuntimeAppPermission.Camera)
        launch()
        compose.onNode(hasText("Not now")).performClick()
        compose.onNode(hasText("Use screen")).performScrollTo().performClick()
        compose.onNode(hasContentDescription("Camera is off. Tap to turn it on")).performClick()
        app.deniedRuntimePermissions = emptySet()
        compose.onNode(hasText("Allow camera")).performClick()
        compose.waitUntil(UI_TIMEOUT) {
            compose
                .onAllNodes(hasContentDescription("Camera preview. Tap to turn the camera off"))
                .fetchSemanticsNodes()
                .isNotEmpty()
        }

        compose.onNode(hasTestTag("recording-source")).performClick()
        compose.onNode(hasText("Camera") and hasTestTag("source-CAMERA")).performClick()

        compose.onNode(hasText("Cap needs your camera")).assertDoesNotExist()
        compose.onNode(hasContentDescription("Camera preview")).assertExists()
    }

    @Test
    fun studioRecordsTheScreenOrOneAppAndNeverOnlyTheCamera() {
        val automation = InstrumentationRegistry.getInstrumentation().uiAutomation
        automation.grantRuntimePermission(app.packageName, Manifest.permission.CAMERA)
        automation.grantRuntimePermission(app.packageName, Manifest.permission.RECORD_AUDIO)
        launch()
        compose.waitUntil(UI_TIMEOUT) {
            compose.onAllNodes(hasTestTag("recording-source")).fetchSemanticsNodes().isNotEmpty()
        }

        compose.onNode(hasContentDescription("Studio Mode")).performClick()

        if (!SharedScreen.canBeOneApp) {
            compose.onNode(hasTestTag("recording-source")).assertDoesNotExist()
            return
        }
        compose.onNode(hasTestTag("recording-source") and hasText("Screen")).performClick()
        compose.onNode(hasTestTag("source-CAMERA")).assertDoesNotExist()
        compose.onNode(hasTestTag("source-ONE_APP")).performClick()
        compose.onNode(hasText("Record one app")).assertIsDisplayed()
    }

    @Test
    fun androidIsAskedForWhatHomeSays() {
        assumeTrue(SharedScreen.canBeOneApp)
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        for (permission in
            listOf(Manifest.permission.RECORD_AUDIO, Manifest.permission.POST_NOTIFICATIONS)) {
            instrumentation.uiAutomation.grantRuntimePermission(app.packageName, permission)
        }
        val device = UiDevice.getInstance(instrumentation)
        launch()
        for ((source, asked) in
            listOf("SCREEN" to ENTIRE_SCREEN, "ONE_APP" to SINGLE_APP, "SCREEN" to ENTIRE_SCREEN)) {
            compose.onNode(hasTestTag("recording-source")).performClick()
            compose.onNode(hasTestTag("source-$source")).performClick()
            compose.onNode(hasContentDescription("Start recording")).performClick()
            compose.waitForIdle()
            assertNotNull(source, device.wait(Until.findObject(By.text(asked)), UI_TIMEOUT))
            device.pressBack()
            assertTrue(device.wait(Until.gone(By.text(asked)), UI_TIMEOUT))
        }
    }

    @Test
    fun oneAppIsKeptForNextTimeAndLeavesTheFloatingCameraOut() {
        assumeTrue(SharedScreen.canBeOneApp)
        InstrumentationRegistry.getInstrumentation()
            .uiAutomation
            .grantRuntimePermission(app.packageName, Manifest.permission.CAMERA)
        launch()
        compose.onNode(hasTestTag("recording-source")).performClick()
        compose.onNode(hasTestTag("source-ONE_APP")).performClick()
        compose
            .onNode(hasContentDescription("Camera preview. Tap", substring = true))
            .assertDoesNotExist()
        compose.waitUntil(UI_TIMEOUT) {
            runBlocking { app.services.capture.selection() }.oneApp
        }
        scenario.close()

        launch()
        compose.onNode(hasTestTag("recording-source") and hasText("One app")).assertIsDisplayed()
        compose.onNode(hasText("Record one app")).assertIsDisplayed().assertIsEnabled()
        compose.onNode(hasTestTag("recording-source")).performClick()
        compose.onNode(hasTestTag("source-SCREEN")).performClick()
        compose.onNode(hasText("Record screen")).assertIsDisplayed()
    }

    @Test
    fun freshInstantStartsOnScreenWithoutRequestingPermissions() {
        app.deniedRuntimePermissions =
            setOf(RuntimeAppPermission.Camera, RuntimeAppPermission.Notifications)
        launch()

        compose.onNode(hasTestTag("recording-source") and hasText("Screen")).assertIsDisplayed()
        compose.onNode(hasText("Record screen")).assertIsDisplayed().assertIsEnabled()
        compose.onNode(hasText("Use your camera?")).assertDoesNotExist()
        compose
            .onNode(hasText(app.getString(R.string.permission_notifications_title)))
            .assertDoesNotExist()
        assertEquals(
            PermissionMemory.Fresh,
            app.services.firstRun.permissionMemory(Manifest.permission.CAMERA),
        )
        assertNull(savedInstantMode())
    }

    @Test
    fun aColdRecorderRestoresCameraAndOffersScreenWithoutRequiringAccess() {
        app.deniedRuntimePermissions = setOf(RuntimeAppPermission.Camera)
        launch()
        compose.onNode(hasTestTag("recording-source")).performScrollTo().performClick()
        compose.onNode(hasTestTag("source-CAMERA")).performClick()
        compose.waitUntil(UI_TIMEOUT) { savedInstantMode() == "CAMERA" }
        compose.onNode(hasText("Not now")).performClick()
        scenario.close()

        launch()
        compose.onNode(hasTestTag("recording-source") and hasText("Camera")).assertExists()
        compose.onNode(hasText("Use your camera?")).assertIsDisplayed()
        compose.onAllNodes(hasText("Allow camera")).assertCountEquals(1)
        compose.onNode(hasText("Not now")).performClick()
        compose.onNode(hasText("Allow camera")).assertIsDisplayed().assertIsEnabled()
        compose.onNode(hasText("Use screen")).assertIsDisplayed().performClick()
        compose.waitUntil(UI_TIMEOUT) { savedInstantMode() == "SCREEN" }
        compose.onNode(hasText("Record screen")).assertIsEnabled()
        assertEquals(
            PermissionMemory.Fresh,
            app.services.firstRun.permissionMemory(Manifest.permission.CAMERA),
        )
    }

    private fun savedInstantMode() = runBlocking { app.services.capture.instantMode() }

    private fun launch() {
        scenario =
            ActivityScenario.launch(
                Intent(app, MainActivity::class.java)
                    .putExtra(
                        LaunchArguments.API_BASE_URL,
                        InstrumentationRegistry.getArguments().getString("capFixtureUrl")
                            ?: "http://localhost:4310",
                    )
                    .putExtra(
                        LaunchArguments.DEBUG_SESSION,
                        "0f3a5c2e-6b4d-4a7f-9e1c-2d3b4a5c6d7e:user_richie",
                    )
            )
        compose.waitUntil(UI_TIMEOUT) {
            compose
                .onAllNodes(hasContentDescription("Open the library"))
                .fetchSemanticsNodes()
                .isNotEmpty()
        }
    }

    private companion object {
        const val UI_TIMEOUT = 15_000L
        val SINGLE_APP: Pattern =
            Pattern.compile("A single app|Share one app", Pattern.CASE_INSENSITIVE)
        val ENTIRE_SCREEN: Pattern =
            Pattern.compile("(Share )?(Entire|Full) screen", Pattern.CASE_INSENSITIVE)
    }
}
