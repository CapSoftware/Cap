package so.cap.mobile

import android.content.Intent
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.assertTextEquals
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.performSemanticsAction
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.text.TextRange
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import java.util.UUID
import kotlinx.coroutines.runBlocking
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import so.cap.kit.RecordedSegment
import so.cap.kit.RecordingCut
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
        compose.onNode(hasTestTag("afterOpenCap")).assertDoesNotExist()
    }

    @Test
    fun backAndCloseKeepTheFailedRecordingAvailableForRetry() {
        compose.onNode(hasTestTag("failedRecordings")).assertDoesNotExist()
        val id = failUpload()
        scenario.onActivity { it.onBackPressedDispatcher.onBackPressed() }
        assertEquals(RecordingJob.Phase.FAILED, app.services.recordingUploads.job(id)?.phase)
        openFailure()
        compose.onNode(hasTestTag("afterClose")).performClick()
        assertEquals(RecordingJob.Phase.FAILED, app.services.recordingUploads.job(id)?.phase)
        openFailure()

        relay.refusesCompletion = false
        compose.onNode(hasTestTag("afterRetry")).performClick()
        compose.waitUntil(UI_TIMEOUT) {
            compose
                .onAllNodes(hasText("Live.", substring = true))
                .fetchSemanticsNodes()
                .isNotEmpty()
        }
        assertNull(app.services.recordingUploads.job(id))
        compose.onNode(hasTestTag("afterClose")).performClick()
        compose.onNode(hasTestTag("failedRecordings")).assertDoesNotExist()
    }

    @Test
    fun onlyConfirmingDiscardRemovesTheRecording() {
        val id = failUpload()
        compose.onNode(hasTestTag("afterClose")).performClick()
        val other = failUpload(seconds = 7)
        compose.onNode(hasTestTag("afterClose")).performClick()
        compose.onNode(hasTestTag("failedRecordings")).performClick()
        compose.onNode(hasText("0:02")).performScrollTo().performClick()
        compose.onNode(hasTestTag("afterDiscard")).performScrollTo().performClick()
        compose.onNode(hasTestTag("confirm-leave")).performScrollTo().performClick()
        assertEquals(RecordingJob.Phase.FAILED, app.services.recordingUploads.job(id)?.phase)
        compose.onNode(hasTestTag("afterDiscard")).performScrollTo().performClick()
        compose.onNode(hasTestTag("confirm-act")).performScrollTo().performClick()
        compose.waitUntil(UI_TIMEOUT) {
            compose.onAllNodes(hasTestTag("afterClose")).fetchSemanticsNodes().isEmpty()
        }
        assertNull(app.services.recordingUploads.job(id))
        assertEquals(RecordingJob.Phase.FAILED, app.services.recordingUploads.job(other)?.phase)
        openFailure()
        compose.onNode(hasText("0:07")).performScrollTo().assertIsDisplayed()
    }

    private fun failUpload(seconds: Int = 2): String {
        relay.refusesCompletion = true
        val job =
            RecordingJob(
                userId = "user_richie",
                title = "Test recording",
                format = RecordingJob.Format(width = 1080, height = 1920, fps = 30),
                organizationId = null,
                folderId = null,
                hasAudio = false,
                capId = "cap_rec$seconds",
                segments =
                    listOf(
                        RecordedSegment(
                            RecordingTrack.VIDEO,
                            0,
                            0.0,
                            8,
                            RecordedSegment.State.UPLOADED,
                        ),
                        RecordedSegment(
                            RecordingTrack.VIDEO,
                            1,
                            seconds.toDouble(),
                            8,
                            RecordedSegment.State.UPLOADED,
                        ),
                    ),
            )
        scenario.onActivity {
            app.services.recordingUploads.begin(job)
            app.services.recordingUploads.finish(job.id, seconds.toDouble())
            app.services.recordingCoordinator.cameraRecordingStopped(job.id)
        }
        compose.waitUntil(UI_TIMEOUT) {
            compose.onAllNodes(hasTestTag("afterRetry")).fetchSemanticsNodes().isNotEmpty()
        }
        return job.id
    }

    private fun openFailure() {
        compose.onNode(hasTestTag("failedRecordings")).assertIsDisplayed().performClick()
        compose.onNode(hasTestTag("afterRetry")).assertIsDisplayed()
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
    fun theNameCapGivesFitsAndRenamingShowsAndReplacesAllOfIt() {
        val given = "Screen Recording Dec 23, 2026, 10:07 PM"
        finishUpload(given)
        val name = compose.onNode(hasTestTag("afterRename"))
        val layouts = mutableListOf<TextLayoutResult>()
        name.performSemanticsAction(SemanticsActions.GetTextLayoutResult) { it(layouts) }
        assertFalse("$given is cut off", layouts.single().hasVisualOverflow)

        lateinit var keyboard: KeyboardSettled
        scenario.onActivity { keyboard = KeyboardSettled(it) }
        compose.registerIdlingResource(keyboard)
        try {
            name.performClick()
            val editing = name.fetchSemanticsNode()
            assertEquals(
                TextRange(0, given.length),
                editing.config[SemanticsProperties.TextSelectionRange],
            )
            var free = 0
            scenario.onActivity {
                val decor = it.window.decorView
                val insets = checkNotNull(ViewCompat.getRootWindowInsets(decor))
                free = decor.height - insets.getInsets(WindowInsetsCompat.Type.ime()).bottom
            }
            assertTrue(
                "the name ends at ${editing.boundsInWindow.bottom}, the keyboard starts at $free",
                editing.boundsInWindow.bottom <= free,
            )
        } finally {
            compose.unregisterIdlingResource(keyboard)
        }
    }

    @Test
    fun openingTheCapNeverShowsHomeInBetween() {
        finishUpload("Quarterly walkthrough")
        compose.onNode(hasTestTag("afterOpenCap")).assertIsEnabled()
        compose.mainClock.autoAdvance = false
        compose.onNode(hasTestTag("afterOpenCap")).performClick()
        repeat(FLIGHT_FRAMES) {
            compose.mainClock.advanceTimeByFrame()
            compose.onNode(hasContentDescription("Start recording")).assertDoesNotExist()
        }
        compose.mainClock.autoAdvance = true
        compose.onNode(hasTestTag("afterOpenCap")).assertDoesNotExist()
        scenario.onActivity { it.onBackPressedDispatcher.onBackPressed() }
        compose.onNode(hasContentDescription("Start recording")).assertIsDisplayed()
    }

    @Test
    fun aRecordingThatStoppedByItselfSaysWhyOnItsPageOnly() {
        finishUpload("Quarterly walkthrough", RecordingCut.PHONE_LOCKED)
        compose
            .onNode(hasTestTag("afterCut"))
            .assertTextEquals(
                "The screen turned off, so the recording stopped at 0:02. It's saved."
            )
        compose.onNode(hasText("Recording stopped", substring = true)).assertDoesNotExist()
    }

    private fun finishUpload(title: String, cut: RecordingCut? = null) {
        val job =
            RecordingJob(
                userId = "user_richie",
                title = title,
                format = RecordingJob.Format(width = 1080, height = 1920, fps = 30),
                organizationId = null,
                folderId = null,
                hasAudio = false,
                capId = "demo",
                shareUrl = "https://cap.so/s/demo",
                segments =
                    listOf(0.0, 2.0).mapIndexed { index, duration ->
                        RecordedSegment(
                            RecordingTrack.VIDEO,
                            index,
                            duration,
                            8,
                            RecordedSegment.State.UPLOADED,
                        )
                    },
            )
        scenario.onActivity {
            app.services.recordingUploads.begin(job)
            app.services.recordingUploads.finish(job.id, 2.0, cut)
            app.services.recordingCoordinator.cameraRecordingStopped(job.id)
        }
        compose.waitUntil(UI_TIMEOUT) {
            compose
                .onAllNodes(hasText("Live.", substring = true))
                .fetchSemanticsNodes()
                .isNotEmpty()
        }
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
        const val FLIGHT_FRAMES = 60
    }
}
