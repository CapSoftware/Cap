package so.cap.mobile

import android.Manifest
import android.content.Intent
import android.content.res.Configuration
import android.media.AudioManager
import android.media.AudioRecordingConfiguration
import android.os.Build
import android.os.Handler
import android.os.Looper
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
import java.util.concurrent.atomic.AtomicInteger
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
import so.cap.mobile.services.LiveRecordings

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
        app.preselectCameraSource()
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
        compose.onNode(hasText("Uploads as you record.")).assertIsDisplayed()
        compose.onNode(hasTestTag("recording-source")).performClick()
        compose.onNode(hasText("Camera") and hasTestTag("source-CAMERA")).assertIsSelected()
        compose.onNode(hasText("Screen") and hasTestTag("source-SCREEN")).assertIsNotSelected()
        compose.onNode(hasTestTag("source-CAMERA")).performClick()
        assertTrue(cameraFlipVisible())
        compose.onNode(hasContentDescription("Camera preview")).assertIsDisplayed()
        compose
            .onNode(hasContentDescription("Camera preview. Tap to turn the camera off"))
            .assertDoesNotExist()
        compose.onNode(hasContentDescription("Start recording")).assertIsDisplayed()
    }

    @Test
    fun theMicrophoneOpensForARecordingAndNeverBefore() {
        val audio = app.getSystemService(AudioManager::class.java)
        val openings = AtomicInteger()
        val callback =
            object : AudioManager.AudioRecordingCallback() {
                private var open = false

                override fun onRecordingConfigChanged(configs: List<AudioRecordingConfiguration>) {
                    if (configs.isNotEmpty() && !open) openings.incrementAndGet()
                    open = configs.isNotEmpty()
                }
            }
        audio.registerAudioRecordingCallback(callback, Handler(Looper.getMainLooper()))
        try {
            compose.onNode(hasContentDescription("Studio Mode")).performClick()
            compose.onNode(hasContentDescription("Instant Mode")).performClick()
            compose.onNode(hasTestTag("recording-source")).performClick()
            compose.onNode(hasTestTag("source-SCREEN")).performClick()
            compose.onNode(hasContentDescription("Microphone")).assertIsOn()
            compose.onNode(hasTestTag("recording-source")).performClick()
            compose.onNode(hasTestTag("source-CAMERA")).performClick()
            awaitCamera()
            assertEquals(0, openings.get())

            // Openings are told in order, so one on Home would be counted before the recording's.
            compose.onNode(hasContentDescription("Start recording")).performClick()
            compose.waitUntil(15_000) { openings.get() > 0 }
            assertEquals(1, openings.get())
        } finally {
            audio.unregisterAudioRecordingCallback(callback)
            // A recording that was left running is the page the next launch opens on.
            if (LiveRecordings.current.value != null) {
                compose.onNode(hasContentDescription("Stop recording")).performClick()
                compose.waitUntil(15_000) { LiveRecordings.current.value == null }
            }
            scenario.onActivity { app.services.recordingCoordinator.dismissAfter() }
        }
    }

    @Test
    fun theMicrophoneButtonTurnsTheMicrophoneOffAndOnBeforeACameraRecording() {
        compose.onNode(hasTestTag("recording-source")).performClick()
        compose.onNode(hasText("Camera") and hasTestTag("source-CAMERA")).assertIsSelected()
        compose.onNode(hasTestTag("source-CAMERA")).performClick()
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
        compose.onNode(hasTestTag("recording-source")).performClick()
        compose.onNode(hasText("Screen") and hasTestTag("source-SCREEN")).performClick()

        compose.onNode(hasTestTag("recording-source")).performClick()
        compose.onNode(hasText("Screen") and hasTestTag("source-SCREEN")).assertIsSelected()
        compose.onNode(hasTestTag("source-SCREEN")).performClick()
        compose.onNode(hasContentDescription("Start recording")).assertIsDisplayed()
        compose.onNode(hasText("Uploads as you record.")).assertIsDisplayed()
        assertFalse(cameraFlipVisible())

        compose.onNode(hasTestTag("recording-source")).performClick()
        compose.onNode(hasText("Camera") and hasTestTag("source-CAMERA")).performClick()
        awaitCamera()
        assertTrue(cameraFlipVisible())
    }

    @Test
    fun studioModeIsPartOfTheDial() {
        compose.onNode(hasContentDescription("Studio Mode")).performClick()

        compose.onNode(hasContentDescription("Studio Mode")).assertIsSelected()
        compose.onNode(hasText("Edit before you share.")).assertIsDisplayed()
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
    fun recordAgainOnAResultShownOverTheLibraryStartsTheCountdown() {
        compose.onNode(hasContentDescription("Open the library")).performClick()
        compose.onNode(hasContentDescription("Launch folder, 4 Caps")).assertIsDisplayed()
        scenario.onActivity {
            app.services.recordingCoordinator.cameraRecordingStopped(UUID.randomUUID().toString())
        }

        compose.onNode(hasTestTag("afterRecordAnother")).performClick()

        compose.waitUntil(15_000) {
            compose
                .onAllNodes(hasContentDescription("Cancel") and isEnabled())
                .fetchSemanticsNodes()
                .isNotEmpty()
        }
        compose.onNode(hasContentDescription("Launch folder, 4 Caps")).assertDoesNotExist()
        compose.onNode(hasContentDescription("Cancel")).performClick()
        awaitCamera()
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
    fun theRecorderHomeShowsTheAccountAndLibraryEntries() {
        compose.onNode(hasContentDescription("Account and settings")).assertIsDisplayed()
        compose.onNode(hasContentDescription("Open the library")).assertIsDisplayed()
    }
}
