package so.cap.mobile

import android.content.Intent
import android.graphics.Bitmap
import android.graphics.Color
import android.net.Uri
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.semantics.ProgressBarRangeInfo
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.SemanticsNodeInteraction
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.performSemanticsAction
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.test.swipe
import androidx.core.graphics.createBitmap
import androidx.core.net.toUri
import androidx.lifecycle.ViewModelProvider
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import androidx.test.espresso.Espresso
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import so.cap.kit.BackgroundConfiguration
import so.cap.kit.BackgroundSource
import so.cap.kit.DeepLink
import so.cap.kit.RecorderLaunchMode
import so.cap.kit.Rgb
import so.cap.kit.StudioProject
import so.cap.kit.StudioRecording
import so.cap.kit.StudioTrack
import so.cap.mobile.features.cap.CapDetailModels

/**
 * A link, a notice and a shortcut open at once over an edit, and Back leads to the edit as it was.
 */
@RunWith(AndroidJUnit4::class)
class OpenOverAnEditTest {
    @get:Rule(order = FreshAppState.OUTERMOST) val fresh = FreshAppState()
    @get:Rule val compose = createEmptyComposeRule()

    private val app = ApplicationProvider.getApplicationContext<CapApplication>()
    private val fixture =
        InstrumentationRegistry.getArguments().getString("capFixtureUrl") ?: "http://localhost:4310"
    private lateinit var studio: String
    private lateinit var shot: String
    private lateinit var scenario: ActivityScenario<MainActivity>

    @Before
    fun seedProjects() {
        studio = recording("Edited")
        val pictures = app.services.screenshotProjects
        shot =
            pictures
                .create(600, 900, session = pictures.session()) {
                    createBitmap(600, 900)
                        .apply { eraseColor(Color.WHITE) }
                        .compress(Bitmap.CompressFormat.PNG, 100, it)
                }
                .id
    }

    @After
    fun signOut() {
        if (::scenario.isInitialized) scenario.close()
        app.services.vault.clear()
        app.services.studioProjects.removeAll()
        app.services.screenshotProjects.removeAll()
    }

    private fun recording(title: String): String {
        val projects = app.services.studioProjects
        val id = projects.create()
        solidVideo(
                app,
                "over-$title",
                360,
                640,
                listOf(Color.MAGENTA to 2_000L, Color.GREEN to 2_000L),
            )
            .copyTo(projects.screen(id), overwrite = true)
        projects.save(
            StudioProject(
                id = id,
                title = title,
                createdAt = 0,
                recording = StudioRecording(4.0, StudioTrack(360, 640)),
                background =
                    BackgroundConfiguration(
                        BackgroundSource.Color(Rgb(30, 30, 30)),
                        PADDING_BEFORE,
                    ),
                zoomsSuggested = true,
            )
        )
        return id
    }

    private fun intent() = Intent(app, MainActivity::class.java)

    private fun launch(notice: String, id: String) {
        scenario =
            ActivityScenario.launch(
                intent()
                    .putExtra(notice, id)
                    .putExtra(LaunchArguments.API_BASE_URL, fixture)
                    .putExtra(
                        LaunchArguments.DEBUG_SESSION,
                        "0f3a5c2e-6b4d-4a7f-9e1c-2d3b4a5c6d7e:user_richie",
                    )
            )
    }

    private fun tap(tapped: Intent) =
        app.startActivity(tapped.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))

    private fun tapLink(id: String) = tap(intent().setAction(Intent.ACTION_VIEW).setData(link(id)))

    private fun link(id: String): Uri = "cap://s/$id".toUri()

    private fun tapNotice(notice: String, id: String) = tap(intent().putExtra(notice, id))

    private fun tapShortcut() =
        tap(
            intent()
                .setAction(Intent.ACTION_VIEW)
                .setData(DeepLink.recorderUrl(RecorderLaunchMode.INSTANT, start = false).toUri())
        )

    private fun await(matcher: SemanticsMatcher) =
        compose.waitUntil(WAIT_MILLIS) {
            compose.onAllNodes(matcher).fetchSemanticsNodes().isNotEmpty()
        }

    private fun awaitCap(id: String) {
        compose.waitUntil(WAIT_MILLIS) {
            var open = false
            scenario.onActivity {
                val models = ViewModelProvider(it)[CapDetailModels::class.java]
                open = models.player(Route.Cap(id))?.duration != null
            }
            open
        }
        compose.onNodeWithTag("studio-editor").assertDoesNotExist()
        compose.onNodeWithTag("screenshot-editor").assertDoesNotExist()
    }

    private fun SemanticsNodeInteraction.set(value: Float) =
        performSemanticsAction(SemanticsActions.SetProgress) { it(value) }

    private fun SemanticsNodeInteraction.value(): ProgressBarRangeInfo =
        fetchSemanticsNode().config[SemanticsProperties.ProgressBarRangeInfo]

    private val padding
        get() = compose.onNodeWithTag("studio-background-padding")

    private val undo
        get() = compose.onNode(hasContentDescription("Undo", substring = true))

    private fun edit() {
        await(hasTestTag("studio-timeline"))
        compose.onNodeWithTag("studio-timeline").set(PLACE)
        compose.onNodeWithTag("studio-tool-background").performScrollTo().performClick()
        compose.onNodeWithTag("studio-background-spacing").performScrollTo().performClick()
        padding.set(PADDING_AFTER)
        compose.waitForIdle()
        assertEquals(PADDING_AFTER, padding.value().current, 0.5f)
    }

    private fun theEditIsAsItWas() {
        await(hasTestTag("studio-background-padding"))
        assertEquals(PADDING_AFTER, padding.value().current, 0.5f)
        undo.assertIsEnabled()
    }

    private fun undoAndCheckThePlace() {
        undo.performClick()
        compose.waitForIdle()
        assertEquals(PADDING_BEFORE.toFloat(), padding.value().current, 0.5f)
        undo.assertIsNotEnabled()
        compose.onNodeWithTag("studio-back").performClick()
        compose.waitForIdle()
        assertEquals(PLACE, compose.onNodeWithTag("studio-timeline").value().current, 0.05f)
    }

    @Test
    fun aLinkOpensOverAStudioEditAndBackReturnsToItAsItWas() {
        launch(MainActivity.OPEN_STUDIO, studio)
        edit()

        tapLink("cap_stress")
        awaitCap("cap_stress")
        Espresso.pressBack()

        theEditIsAsItWas()
        undoAndCheckThePlace()
    }

    @Test
    fun theExportSheetIsStillOpenOnTheShapeThatWasChosen() {
        launch(MainActivity.OPEN_STUDIO, studio)
        await(hasTestTag("studio-timeline"))
        compose.onNodeWithTag("studio-export").performClick()
        compose.onNodeWithTag("export-shape-square").performScrollTo().performClick()

        tapLink("cap_stress")
        awaitCap("cap_stress")
        Espresso.pressBack()

        await(hasTestTag("export-shape-square"))
        compose.onNodeWithTag("export-shape-square").assertIsSelected()
        Espresso.pressBack()
        compose.onNodeWithTag("export-shape-square").assertDoesNotExist()
        await(hasTestTag("studio-timeline"))
    }

    @Test
    fun aNoticeOpensOverAStudioEditAndBackReturnsToItAsItWas() {
        val another = recording("Another")
        launch(MainActivity.OPEN_STUDIO, studio)
        edit()

        tapNotice(MainActivity.OPEN_SCREENSHOT, shot)
        await(hasTestTag("screenshot-editor"))
        Espresso.pressBack()
        theEditIsAsItWas()

        tapNotice(MainActivity.OPEN_STUDIO, another)
        await(hasTestTag("studio-tool-background"))
        padding.assertDoesNotExist()
        undo.assertIsNotEnabled()
        Espresso.pressBack()

        theEditIsAsItWas()
        undoAndCheckThePlace()
    }

    @Test
    fun aShortcutOpensTheRecorderOverAStudioEditAndBackReturnsToItAsItWas() {
        launch(MainActivity.OPEN_STUDIO, studio)
        edit()

        tapShortcut()
        await(hasContentDescription("Account and settings"))
        compose.onNodeWithTag("studio-editor").assertDoesNotExist()
        Espresso.pressBack()

        theEditIsAsItWas()
        undoAndCheckThePlace()
    }

    @Test
    fun everythingTappedWhileEditingStaysOnTheWayBack() {
        launch(MainActivity.OPEN_STUDIO, studio)
        edit()

        tapLink("cap_stress")
        awaitCap("cap_stress")
        tapNotice(MainActivity.OPEN_SCREENSHOT, shot)
        await(hasTestTag("screenshot-editor"))

        Espresso.pressBack()
        awaitCap("cap_stress")
        Espresso.pressBack()
        theEditIsAsItWas()
    }

    @Test
    fun aLinkOpensOverAScreenshotAndBackReturnsToItsMarks() {
        launch(MainActivity.OPEN_SCREENSHOT, shot)
        await(hasTestTag("screenshot-canvas"))
        compose.onNodeWithTag("screenshot-tool-arrow").performScrollTo().performClick()
        compose.onNodeWithTag("screenshot-canvas").performTouchInput {
            swipe(Offset(width * 0.3f, height * 0.3f), Offset(width * 0.7f, height * 0.5f), 600)
        }
        val undoArrow = hasContentDescription("Undo add arrow")
        compose.onNode(undoArrow).assertIsEnabled()

        tapLink("cap_stress")
        awaitCap("cap_stress")
        Espresso.pressBack()

        await(hasTestTag("screenshot-canvas"))
        compose.onNode(undoArrow).assertIsDisplayed().performClick()
        compose.onNode(hasContentDescription("Redo add arrow")).assertIsEnabled()
    }

    private companion object {
        const val PLACE = 1.5f
        const val PADDING_BEFORE = 10.0
        const val PADDING_AFTER = 30f
        const val WAIT_MILLIS = 20_000L
    }
}
