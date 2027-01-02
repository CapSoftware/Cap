package so.cap.mobile.features.studio

import android.content.Intent
import android.graphics.Color
import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.core.graphics.get
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import so.cap.kit.EditRange
import so.cap.kit.RecordingCut
import so.cap.kit.StudioProject
import so.cap.kit.StudioRecording
import so.cap.kit.StudioTrack
import so.cap.mobile.CapApplication
import so.cap.mobile.FreshAppState
import so.cap.mobile.LaunchArguments
import so.cap.mobile.MainActivity
import so.cap.mobile.services.StudioRecordingService
import so.cap.mobile.services.message
import so.cap.mobile.solidVideo

@RunWith(AndroidJUnit4::class)
class LeavingAnEditTest {
    @get:Rule(order = FreshAppState.OUTERMOST) val fresh = FreshAppState()
    @get:Rule val compose = createEmptyComposeRule()

    private val app = ApplicationProvider.getApplicationContext<CapApplication>()
    private val projects = app.services.studioProjects
    private val exports = app.services.studioExports
    private lateinit var project: StudioProject

    @Before
    fun aRecording() {
        val id = projects.create()
        solidVideo(app, "leaving", 360, 640, listOf(Color.RED to 2_000L, Color.GREEN to 2_000L))
            .copyTo(projects.screen(id), overwrite = true)
        project =
            StudioProject(
                id = id,
                title = "Leaving",
                createdAt = 0,
                recording = StudioRecording(4.0, StudioTrack(360, 640)),
                zoomsSuggested = true,
            )
        projects.save(project)
    }

    @After
    fun clear() {
        InstrumentationRegistry.getInstrumentation().runOnMainSync(exports::cancel)
        app.services.vault.clear()
        projects.removeAll()
    }

    private fun editing(test: () -> Unit) {
        val launch =
            Intent(app, MainActivity::class.java)
                .putExtra(MainActivity.OPEN_STUDIO, project.id)
                .putExtra(
                    LaunchArguments.API_BASE_URL,
                    InstrumentationRegistry.getArguments().getString("capFixtureUrl")
                        ?: "http://localhost:4310",
                )
                .putExtra(
                    LaunchArguments.DEBUG_SESSION,
                    "0f3a5c2e-6b4d-4a7f-9e1c-2d3b4a5c6d7e:user_richie",
                )
        ActivityScenario.launch<MainActivity>(launch).use {
            await("studio-timeline")
            test()
        }
    }

    private fun await(tag: String) =
        compose.waitUntil(WAIT_MILLIS) {
            compose.onAllNodes(hasTestTag(tag)).fetchSemanticsNodes().isNotEmpty()
        }

    private fun awaitNoEditor() =
        compose.waitUntil(WAIT_MILLIS) {
            compose.onAllNodes(hasTestTag("studio-editor")).fetchSemanticsNodes().isEmpty()
        }

    @Test
    fun theCrossLeavesWithAToolOpen() = editing {
        compose.onNodeWithTag("studio-tool-background").performScrollTo().performClick()
        await("studio-panel")
        compose.onNodeWithContentDescription("Close").performClick()
        awaitNoEditor()
    }

    @Test
    fun anExportThatGoesOnIsOnHomeAndLeadsBackToItsEdit() = editing {
        compose.onNodeWithContentDescription("Close").performClick()
        awaitNoEditor()
        compose.runOnUiThread {
            exports.start(
                StudioExportRequest(project, listOf(null), ExportQuality.HD, false),
                null,
            )
        }
        await("studio-export-state")
        compose.onNodeWithTag("studio-export-state").performClick()
        await("studio-panel")
    }

    @Test
    fun aRecordingThatComesBackSaysWhyItEndsWhereItDoesOnce() = editing {
        compose.onNodeWithContentDescription("Close").performClick()
        awaitNoEditor()
        val why = RecordingCut.CAP_CLOSED.message(app.resources, project.recording.duration)
        compose.runOnUiThread { StudioRecordingService.finished(project.id, why) }
        await("studio-editor")
        val said = hasText(why)
        compose.waitUntil(WAIT_MILLIS) {
            compose.onAllNodes(said).fetchSemanticsNodes().isNotEmpty()
        }
        compose.waitUntil(WAIT_MILLIS) {
            compose.onAllNodes(said).fetchSemanticsNodes().isEmpty()
        }
        compose.onNodeWithContentDescription("Close").performClick()
        awaitNoEditor()
        compose.onNode(said).assertDoesNotExist()
    }

    @Test
    fun theOpeningPictureIsTheOneTheEditStartsOnNow() {
        assertNull(OpeningPicture.read(projects, project))
        OpeningPicture.keep(projects, project)
        val first = checkNotNull(OpeningPicture.read(projects, project))
        assertEquals(0.0, first.screen.time, 0.0)
        assertTrue(Color.red(first.middle()) > 200)

        val later = project.copy(clips = listOf(EditRange(3.0, 4.0)))
        assertNull(OpeningPicture.read(projects, later))
        OpeningPicture.keep(projects, later)
        assertTrue(Color.green(checkNotNull(OpeningPicture.read(projects, later)).middle()) > 200)
        assertNull(OpeningPicture.read(projects, project))
    }

    @Test
    fun anEditThatWasOpenedHasItsPictureForTheNextTime() {
        editing {
            compose.waitUntil(WAIT_MILLIS) { OpeningPicture.read(projects, project) != null }
        }
        assertNotNull(OpeningPicture.read(projects, project))
    }

    private fun OpeningPicture.middle(): Int =
        screen.image.asAndroidBitmap().let { it[it.width / 2, it.height / 2] }

    private companion object {
        const val WAIT_MILLIS = 20_000L
    }
}
