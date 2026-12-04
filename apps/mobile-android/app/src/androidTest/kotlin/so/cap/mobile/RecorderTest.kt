package so.cap.mobile

import android.Manifest
import android.content.Intent
import android.content.res.Configuration
import android.os.Build
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsNotSelected
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.getBoundsInRoot
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isSelectable
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.compose.ui.test.performClick
import androidx.core.view.WindowCompat
import androidx.lifecycle.Lifecycle
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeoutOrNull
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import so.cap.kit.RecordingUploadEvent

@RunWith(AndroidJUnit4::class)
class RecorderTest {
    @get:Rule val compose = createEmptyComposeRule()

    private val app = ApplicationProvider.getApplicationContext<CapApplication>()
    private val fixture =
        InstrumentationRegistry.getArguments().getString("capFixtureUrl") ?: "http://localhost:4310"
    private lateinit var scenario: ActivityScenario<MainActivity>

    @Before
    fun openTheRecorder() {
        val automation = InstrumentationRegistry.getInstrumentation().uiAutomation
        automation.grantRuntimePermission(app.packageName, Manifest.permission.CAMERA)
        automation.grantRuntimePermission(app.packageName, Manifest.permission.RECORD_AUDIO)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            automation.grantRuntimePermission(
                app.packageName,
                Manifest.permission.POST_NOTIFICATIONS,
            )
        }
        scenario =
            ActivityScenario.launch(
                Intent(app, MainActivity::class.java)
                    .putExtra(LaunchArguments.API_BASE_URL, fixture)
                    .putExtra(
                        LaunchArguments.DEBUG_SESSION,
                        "0f3a5c2e-6b4d-4a7f-9e1c-2d3b4a5c6d7e:user_richie",
                    )
            )
        compose.onNode(hasText("Record") and isSelectable()).performClick()
        awaitCamera()
    }

    @After
    fun signOut() {
        app.services.capture.setMode("INSTANT")
        scenario.close()
        app.services.vault.clear()
    }

    private fun cameraFlipVisible() =
        compose
            .onAllNodes(hasContentDescription("Switch to back camera"))
            .fetchSemanticsNodes()
            .isNotEmpty() ||
            compose
                .onAllNodes(hasContentDescription("Switch to front camera"))
                .fetchSemanticsNodes()
                .isNotEmpty()

    private fun awaitCamera() {
        compose.waitUntil(5_000) { cameraFlipVisible() }
    }

    @Test
    fun theRecorderOffersInstantModeAndTheCamera() {
        compose.onNode(hasContentDescription("Instant Mode")).assertIsSelected()
        compose.onNode(hasText("Camera")).assertIsDisplayed()
        compose.onNode(hasText("Screen")).assertIsNotSelected()
        assertTrue(cameraFlipVisible())
        compose.onNode(hasContentDescription("Start recording")).assertIsDisplayed()
    }

    @Test
    fun leavingCapDuringTheCameraCountdownDoesNotStartRecording() {
        compose.onNode(hasContentDescription("Start recording")).performClick()

        scenario.moveToState(Lifecycle.State.CREATED)
        val started = runBlocking {
            withTimeoutOrNull(4_000) {
                app.services.recordingUploads.events.first { it is RecordingUploadEvent.Created }
            }
        }
        scenario.moveToState(Lifecycle.State.RESUMED)

        assertNull(started)
    }

    @Test
    fun tappingTheShutterDuringTheCameraCountdownCancelsIt() {
        compose.onNode(hasContentDescription("Start recording")).performClick()
        compose.onNode(hasContentDescription("Cancel")).performClick()

        val started = runBlocking {
            withTimeoutOrNull(4_000) {
                app.services.recordingUploads.events.first { it is RecordingUploadEvent.Created }
            }
        }

        assertNull(started)
    }

    @Test
    fun screenModeExplainsHowToRecordTheScreen() {
        compose.onNode(hasText("Screen")).performClick()

        compose.onNode(hasText("Screen")).assertIsSelected()
        compose.onNode(hasText("Record your screen")).assertIsDisplayed()
        compose
            .onNode(hasText("Tap record, then allow Cap to record your screen."))
            .assertIsDisplayed()
        compose.onNode(hasText("Microphone on")).assertIsDisplayed()
        assertFalse(cameraFlipVisible())
        compose.onNode(hasText("Camera")).performClick()
        awaitCamera()
        assertTrue(cameraFlipVisible())
    }

    @Test
    fun theScreenInstructionsEndAboveTheModePicker() {
        compose.onNode(hasText("Screen")).performClick()

        val lastStep =
            compose
                .onNode(hasText("Stop from the notification. Your link is ready straight away."))
                .getBoundsInRoot()
        val picker = compose.onNode(hasText("Camera")).getBoundsInRoot()
        assertTrue("$lastStep overlaps $picker", lastStep.bottom <= picker.top)
    }

    @Test
    fun choosingStudioShowsItsOwnControlsAndIsRememberedNextTime() {
        compose.onNode(hasContentDescription("Studio Mode")).performClick()

        compose.onNode(hasContentDescription("Studio Mode")).assertIsSelected()
        compose.onNode(hasText("Camera on")).assertIsDisplayed()
        compose.onNode(hasText("Camera")).assertDoesNotExist()

        compose.onNode(hasContentDescription("Close")).performClick()
        compose.onNode(hasText("Record") and isSelectable()).performClick()

        compose.onNode(hasContentDescription("Studio Mode")).assertIsSelected()
    }

    @Test
    fun theRecorderShowsLightStatusBarIconsAndRestoresThemOnClose() {
        compose.waitForIdle()
        assertFalse(lightStatusBarIcons())

        compose.onNode(hasContentDescription("Close")).performClick()
        compose.waitForIdle()
        assertEquals(!darkTheme(), lightStatusBarIcons())
    }

    private fun lightStatusBarIcons(): Boolean {
        var light = false
        scenario.onActivity {
            light =
                WindowCompat.getInsetsController(it.window, it.window.decorView)
                    .isAppearanceLightStatusBars
        }
        return light
    }

    private fun darkTheme(): Boolean {
        var dark = false
        scenario.onActivity {
            dark =
                it.resources.configuration.uiMode and Configuration.UI_MODE_NIGHT_MASK ==
                    Configuration.UI_MODE_NIGHT_YES
        }
        return dark
    }

    @Test
    fun closingTheRecorderReturnsToCaps() {
        compose.onNode(hasContentDescription("Close")).performClick()

        compose.onNode(hasContentDescription("Close")).assertDoesNotExist()
        compose.onNode(hasText("Caps") and isSelectable()).assertIsSelected()
    }
}
