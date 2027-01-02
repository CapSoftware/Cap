package so.cap.mobile

import android.Manifest
import android.content.Intent
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isEnabled
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.compose.ui.test.performClick
import androidx.core.net.toUri
import androidx.lifecycle.ViewModelProvider
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import kotlinx.coroutines.runBlocking
import org.junit.After
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import so.cap.kit.DeepLink
import so.cap.kit.RecorderLaunchMode
import so.cap.mobile.app.AppModel
import so.cap.mobile.app.RecorderSurfaceCenter
import so.cap.mobile.features.permissions.RuntimeAppPermission

@RunWith(AndroidJUnit4::class)
class RecorderLaunchTest {
    @get:Rule(order = FreshAppState.OUTERMOST) val fresh = FreshAppState()
    @get:Rule val compose = createEmptyComposeRule()

    private val app = ApplicationProvider.getApplicationContext<CapApplication>()
    private val relay =
        FixtureRelay(
            InstrumentationRegistry.getArguments().getString("capFixtureUrl")
                ?: "http://localhost:4310"
        )
    private lateinit var scenario: ActivityScenario<MainActivity>

    @Before
    fun openTheRecorder() {
        app.preselectCameraSource()
        val automation = InstrumentationRegistry.getInstrumentation().uiAutomation
        automation.grantRuntimePermission(app.packageName, Manifest.permission.CAMERA)
        automation.grantRuntimePermission(app.packageName, Manifest.permission.RECORD_AUDIO)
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
        scenario.close()
        relay.close()
        runBlocking { app.services.discardUnfinishedRecordings() }
        app.services.vault.clear()
    }

    @Test
    fun aStartRequestIsNotRepeatedWhenTheRecorderComesBack() {
        awaitShutter()
        scenario.onActivity {
            ViewModelProvider(it)[AppModel::class.java].openRecorder(
                DeepLink.OpenRecorder(RecorderLaunchMode.INSTANT, start = true)
            )
        }
        compose.waitUntil(UI_TIMEOUT) {
            compose.onAllNodes(hasContentDescription("Cancel")).fetchSemanticsNodes().isNotEmpty()
        }
        compose.onNode(hasContentDescription("Cancel")).performClick()
        awaitShutter()

        compose.onNode(hasContentDescription("Open the library")).performClick()
        compose.onNode(hasContentDescription("Launch folder, 4 Caps")).assertIsDisplayed()
        scenario.onActivity { it.onBackPressedDispatcher.onBackPressed() }
        compose.waitUntil(UI_TIMEOUT) {
            compose
                .onAllNodes(hasContentDescription("Open the library"))
                .fetchSemanticsNodes()
                .isNotEmpty()
        }

        val restarted = runCatching {
            compose.waitUntil(6_000) {
                compose.onAllNodes(hasText(COUNTDOWN)).fetchSemanticsNodes().isNotEmpty() ||
                    app.services.recordingUploads.jobs.isNotEmpty()
            }
        }
        assertTrue("The recorder started the request again", restarted.isFailure)
    }

    @Test
    fun allowingCameraLaterDoesNotReplayADismissedStart() {
        awaitShutter()
        scenario.close()
        val debug = app as DebugCapApplication
        debug.deniedRuntimePermissions = setOf(RuntimeAppPermission.Camera)
        try {
            val mode = RecorderLaunchMode.INSTANT
            val token = app.services.recorderSurfaces.prepareStart(mode)
            scenario =
                ActivityScenario.launch(
                    Intent(app, MainActivity::class.java)
                        .setAction(Intent.ACTION_VIEW)
                        .setData(DeepLink.recorderUrl(mode, start = true).toUri())
                        .putExtra(RecorderSurfaceCenter.EXTRA_START_TOKEN, token)
                        .putExtra(LaunchArguments.API_BASE_URL, relay.origin)
                )
            val dismiss = hasText("Not now")
            compose.waitUntil(UI_TIMEOUT) {
                compose.onAllNodes(dismiss).fetchSemanticsNodes().isNotEmpty()
            }
            compose.onNode(dismiss).performClick()
            compose.onNode(hasText("Use screen")).assertIsDisplayed()
            debug.deniedRuntimePermissions = emptySet()
            compose.onNode(hasText("Allow camera")).performClick()
            awaitShutter()
            compose.onNode(shutter).assertIsDisplayed()
            compose.onNode(hasContentDescription("Cancel")).assertDoesNotExist()
            compose.onNode(hasContentDescription("Stop recording")).assertDoesNotExist()
            assertTrue(app.services.recordingUploads.jobs.isEmpty())
        } finally {
            debug.deniedRuntimePermissions = emptySet()
        }
    }

    private fun awaitShutter() {
        compose.waitUntil(UI_TIMEOUT) {
            compose.onAllNodes(shutter).fetchSemanticsNodes().isNotEmpty()
        }
    }

    private companion object {
        val shutter = hasContentDescription("Start recording") and isEnabled()
        const val COUNTDOWN = "Open what you want to show."
        const val UI_TIMEOUT = 15_000L
    }
}
