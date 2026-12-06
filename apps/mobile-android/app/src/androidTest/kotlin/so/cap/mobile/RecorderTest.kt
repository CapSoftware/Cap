package so.cap.mobile

import android.Manifest
import android.content.Intent
import android.content.res.Configuration
import android.os.Build
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsNotSelected
import androidx.compose.ui.test.assertIsOff
import androidx.compose.ui.test.assertIsOn
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isEnabled
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.compose.ui.test.performClick
import androidx.core.view.WindowCompat
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.ViewModelProvider
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import java.util.UUID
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
import so.cap.mobile.app.LibraryModel
import so.cap.mobile.app.SessionHolder

@RunWith(AndroidJUnit4::class)
class RecorderTest {
    @get:Rule(order = FreshAppState.OUTERMOST) val fresh = FreshAppState()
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
        awaitCamera()
    }

    @After
    fun signOut() {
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
        compose.onNode(hasText("Studio")).assertIsDisplayed()
        compose.onNode(hasText("Screenshot")).assertIsDisplayed()
        compose
            .onNode(hasText("Uploads while you record. The link is ready when you stop."))
            .assertIsDisplayed()
        compose.onNode(hasText("Camera")).assertIsSelected()
        compose.onNode(hasText("Screen")).assertIsNotSelected()
        assertTrue(cameraFlipVisible())
        compose.onNode(hasContentDescription("Camera preview")).assertIsDisplayed()
        compose
            .onNode(hasContentDescription("Camera preview. Tap to turn the camera off"))
            .assertDoesNotExist()
        compose.onNode(hasContentDescription("Start recording")).assertIsDisplayed()
    }

    @Test
    fun theMicrophoneButtonTurnsTheMicrophoneOffAndOnBeforeACameraRecording() {
        compose.onNode(hasText("Camera")).assertIsSelected()
        val microphone = compose.onNode(hasContentDescription("Microphone"))
        microphone.assertIsOn()

        microphone.performClick()
        microphone.assertIsOff()

        microphone.performClick()
        microphone.assertIsOn()
    }

    @Test
    fun leavingCapDuringTheCameraCountdownDoesNotStartRecording() {
        val existingJobs = app.services.recordingUploads.jobs.map { it.id }.toSet()
        compose.onNode(hasContentDescription("Start recording")).performClick()

        scenario.moveToState(Lifecycle.State.CREATED)
        val started = runBlocking {
            withTimeoutOrNull(4_000) {
                var found =
                    app.services.recordingUploads.jobs.firstOrNull { it.id !in existingJobs }
                while (found == null) {
                    kotlinx.coroutines.yield()
                    found =
                        app.services.recordingUploads.jobs.firstOrNull { it.id !in existingJobs }
                }
                found
            }
        }
        scenario.moveToState(Lifecycle.State.RESUMED)

        assertNull(started)
    }

    @Test
    fun tappingTheShutterDuringTheCameraCountdownCancelsIt() {
        val existingJobs = app.services.recordingUploads.jobs.map { it.id }.toSet()
        compose.onNode(hasContentDescription("Start recording")).performClick()
        compose.onNode(hasContentDescription("Cancel")).performClick()

        val started = runBlocking {
            withTimeoutOrNull(4_000) {
                var found =
                    app.services.recordingUploads.jobs.firstOrNull { it.id !in existingJobs }
                while (found == null) {
                    kotlinx.coroutines.yield()
                    found =
                        app.services.recordingUploads.jobs.firstOrNull { it.id !in existingJobs }
                }
                found
            }
        }

        assertNull(started)
    }

    @Test
    fun screenModeUsesTheSameInstantRecorder() {
        compose.onNode(hasText("Screen")).performClick()

        compose.onNode(hasText("Screen")).assertIsSelected()
        compose.onNode(hasContentDescription("Start recording")).assertIsDisplayed()
        compose
            .onNode(hasText("Uploads while you record. The link is ready when you stop."))
            .assertIsDisplayed()
        assertFalse(cameraFlipVisible())

        compose.onNode(hasText("Camera")).performClick()
        awaitCamera()
        assertTrue(cameraFlipVisible())
    }

    @Test
    fun studioModeIsPartOfTheDial() {
        compose.onNode(hasContentDescription("Studio Mode")).performClick()

        compose.onNode(hasContentDescription("Studio Mode")).assertIsSelected()
        compose
            .onNode(
                hasText(
                    "Screen, camera and voice on separate tracks. Edit before anything uploads."
                )
            )
            .assertIsDisplayed()
        compose.onNode(hasContentDescription("Start recording")).assertIsDisplayed()

        compose.onNode(hasContentDescription("Instant Mode")).performClick()
        compose.onNode(hasContentDescription("Instant Mode")).assertIsSelected()
    }

    @Test
    fun screenshotModeIsPartOfTheDial() {
        compose.onNode(hasContentDescription("Screenshot Mode")).performClick()

        compose.onNode(hasContentDescription("Screenshot Mode")).assertIsSelected()
        compose.onNode(hasContentDescription("Import a screenshot")).assertIsDisplayed()

        compose.onNode(hasContentDescription("Instant Mode")).performClick()
        compose.onNode(hasContentDescription("Instant Mode")).assertIsSelected()
    }

    @Test
    fun theRecorderMatchesItsStatusBarIconsToTheThemeAndRestoresThemOnClose() {
        compose.waitForIdle()
        assertEquals(!darkTheme(), lightStatusBarIcons())

        compose.onNode(hasContentDescription("Open the library")).performClick()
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
    fun recordAnotherOnAResultShownOverTheLibraryReturnsToTheRecorder() {
        compose.onNode(hasContentDescription("Open the library")).performClick()
        compose.onNode(hasContentDescription("Launch folder, 4 Caps")).assertIsDisplayed()
        scenario.onActivity {
            app.services.recordingCoordinator.cameraRecordingStopped(UUID.randomUUID().toString())
        }

        compose.onNode(hasTestTag("afterRecordAnother")).performClick()

        awaitCamera()
        compose.onNode(hasContentDescription("Launch folder, 4 Caps")).assertDoesNotExist()
    }

    @Test
    fun theLatestCapKeepsUpdatingWhenCapReturnsFromTheBackground() {
        lateinit var library: LibraryModel
        scenario.onActivity {
            val session = checkNotNull(ViewModelProvider(it)[SessionHolder::class.java].session)
            library = session.library(checkNotNull(session.currentLibraryKey))
        }
        compose.waitUntil(5_000) { library.isPolling }

        scenario.moveToState(Lifecycle.State.CREATED)
        compose.waitUntil(5_000) { !library.isPolling }
        scenario.moveToState(Lifecycle.State.RESUMED)

        compose.waitUntil(5_000) { library.isPolling }
    }

    @Test
    fun theHiddenAccountAndLibraryEntriesCannotLeaveACountdown() {
        val shutter = hasContentDescription("Start recording") and isEnabled()
        compose.waitUntil(10_000) { compose.onAllNodes(shutter).fetchSemanticsNodes().isNotEmpty() }
        compose.onNode(shutter).performClick()
        compose.waitUntil(10_000) {
            compose.onAllNodes(hasContentDescription("Cancel")).fetchSemanticsNodes().isNotEmpty()
        }

        compose.onNode(hasContentDescription("Account and settings")).performClick()
        compose.onNode(hasContentDescription("Open the library")).performClick()

        compose.waitUntil(10_000) { app.services.recordingUploads.jobs.isNotEmpty() }
    }

    @Test
    fun theRecorderHomeShowsTheAccountAndLibraryEntries() {
        compose.onNode(hasContentDescription("Account and settings")).assertIsDisplayed()
        compose.onNode(hasContentDescription("Open the library")).assertIsDisplayed()
    }
}
