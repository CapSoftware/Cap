package so.cap.mobile

import android.Manifest
import android.content.Intent
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isEnabled
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.compose.ui.test.performClick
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

    private fun awaitShutter() {
        compose.waitUntil(UI_TIMEOUT) {
            compose.onAllNodes(shutter).fetchSemanticsNodes().isNotEmpty()
        }
    }

    private companion object {
        val shutter = hasContentDescription("Start recording") and isEnabled()
        const val COUNTDOWN = "Tap the shutter to cancel."
        const val UI_TIMEOUT = 15_000L
    }
}
