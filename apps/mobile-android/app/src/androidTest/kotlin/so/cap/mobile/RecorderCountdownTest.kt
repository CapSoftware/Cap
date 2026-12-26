package so.cap.mobile

import android.Manifest
import android.content.Intent
import androidx.compose.ui.test.click
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isEnabled
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.compose.ui.test.onRoot
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.performTouchInput
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import kotlinx.coroutines.runBlocking
import org.junit.After
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith

@RunWith(AndroidJUnit4::class)
class RecorderCountdownTest {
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
    fun theHiddenAccountAndLibraryEntriesCannotLeaveACountdown() {
        compose.waitUntil(UI_TIMEOUT) {
            compose.onAllNodes(hasText("Source")).fetchSemanticsNodes().isNotEmpty()
        }
        compose.onNode(hasText("Source")).performScrollTo().performClick()
        compose.onNode(hasTestTag("source-CAMERA")).performClick()
        compose.waitUntil(UI_TIMEOUT) {
            compose.onAllNodes(shutter).fetchSemanticsNodes().isNotEmpty()
        }
        val account = hasContentDescription("Account and settings")
        val library = hasContentDescription("Open the library")
        val accountPosition = compose.onNode(account).fetchSemanticsNode().boundsInRoot.center
        val libraryPosition = compose.onNode(library).fetchSemanticsNode().boundsInRoot.center
        compose.onNode(shutter).performClick()
        compose.waitUntil(UI_TIMEOUT) {
            compose.onAllNodes(hasContentDescription("Cancel")).fetchSemanticsNodes().isNotEmpty()
        }

        compose.onNode(account).assertDoesNotExist()
        compose.onNode(library).assertDoesNotExist()
        compose.onRoot().performTouchInput {
            click(accountPosition)
            click(libraryPosition)
        }

        compose.waitUntil(UI_TIMEOUT) { relay.bodies.containsKey(CREATE) }
        compose.waitUntil(UI_TIMEOUT) { app.services.recordingUploads.jobs.isNotEmpty() }
    }

    private companion object {
        val shutter = hasContentDescription("Start recording") and isEnabled()
        const val CREATE = "POST /api/mobile/recordings"
        const val UI_TIMEOUT = 15_000L
    }
}
