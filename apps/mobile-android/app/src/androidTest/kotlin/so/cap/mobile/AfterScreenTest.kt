package so.cap.mobile

import android.content.Intent
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import java.util.UUID
import kotlinx.coroutines.runBlocking
import org.junit.After
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import so.cap.kit.RecordedSegment
import so.cap.kit.RecordingJob
import so.cap.kit.RecordingTrack
import so.cap.kit.RecordingUploads

@RunWith(AndroidJUnit4::class)
class AfterScreenTest {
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
    fun openCap() {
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
        compose.waitUntil(UI_TIMEOUT) {
            compose
                .onAllNodes(hasContentDescription("Open the library"))
                .fetchSemanticsNodes()
                .isNotEmpty()
        }
    }

    @After
    fun closeCap() {
        scenario.close()
        relay.close()
        runBlocking { app.services.discardUnfinishedRecordings() }
        app.services.vault.clear()
    }

    @Test
    fun aFailedUploadKeepsItsCapClosedSoItCanBeTriedAgain() {
        val job =
            RecordingJob(
                userId = "user_richie",
                title = "Cap Recording",
                format = RecordingJob.Format(width = 1080, height = 1920, fps = 30),
                organizationId = null,
                folderId = null,
                hasAudio = false,
            )
        scenario.onActivity {
            RecordingUploads.markActive(job.id, true)
            app.services.recordingUploads.begin(job)
            app.services.recordingCoordinator.cameraRecordingStopped(job.id)
        }
        compose.waitUntil(UI_TIMEOUT) { relay.bodies.containsKey(CREATE) }
        scenario.onActivity {
            app.services.recordingUploads.add(
                RecordedSegment(RecordingTrack.VIDEO, 0, 0.0, 8),
                job.id,
            )
        }

        compose.waitUntil(UI_TIMEOUT) {
            compose.onAllNodes(hasTestTag("afterRetry")).fetchSemanticsNodes().isNotEmpty()
        }

        RecordingUploads.markActive(job.id, false)
        compose.onNode(hasTestTag("afterOpenCap")).assertIsNotEnabled()
    }

    @Test
    fun theLinkIsNotOfferedOrClaimedBeforeItExists() {
        scenario.onActivity {
            app.services.recordingCoordinator.cameraRecordingStopped(UUID.randomUUID().toString())
        }
        compose.waitUntil(UI_TIMEOUT) {
            compose.onAllNodes(hasTestTag("afterShare")).fetchSemanticsNodes().isNotEmpty()
        }

        compose.onNode(hasText("already copied", substring = true)).assertDoesNotExist()
        compose.onNode(hasText("as soon as it is ready", substring = true)).assertExists()
        compose.onNode(hasTestTag("afterShare")).assertIsNotEnabled()
        compose.onNode(hasTestTag("afterCopy")).assertIsNotEnabled()
    }

    @Test
    fun theCloseButtonStaysBelowTheStatusBar() {
        scenario.onActivity {
            app.services.recordingCoordinator.cameraRecordingStopped(UUID.randomUUID().toString())
        }
        compose.waitUntil(UI_TIMEOUT) {
            compose.onAllNodes(hasTestTag("afterClose")).fetchSemanticsNodes().isNotEmpty()
        }
        var statusBar = 0
        scenario.onActivity {
            val insets = checkNotNull(ViewCompat.getRootWindowInsets(it.window.decorView))
            statusBar = insets.getInsets(WindowInsetsCompat.Type.statusBars()).top
        }

        val close = compose.onNode(hasTestTag("afterClose")).fetchSemanticsNode().boundsInWindow
        assertTrue(
            "close button top ${close.top} is under the status bar $statusBar",
            close.top >= statusBar,
        )
    }

    private companion object {
        const val CREATE = "POST /api/mobile/recordings"
        const val UI_TIMEOUT = 15_000L
    }
}
