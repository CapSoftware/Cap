package so.cap.mobile

import android.content.Intent
import android.net.Uri
import androidx.compose.ui.test.IdlingResource
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.click
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isHeading
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.compose.ui.test.percentOffset
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollToNode
import androidx.compose.ui.test.performTouchInput
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat
import androidx.lifecycle.ViewModelProvider
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import kotlinx.coroutines.runBlocking
import org.json.JSONObject
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import so.cap.kit.CapEditState
import so.cap.kit.CapId
import so.cap.mobile.app.SessionHolder
import so.cap.mobile.features.cap.CapDetailModel
import so.cap.mobile.features.cap.CapDetailModels
import so.cap.mobile.features.edit.EditorModel

@RunWith(AndroidJUnit4::class)
class EditorTest {
    @get:Rule(order = FreshAppState.OUTERMOST) val fresh = FreshAppState()
    @get:Rule val compose = createEmptyComposeRule()

    private val app = ApplicationProvider.getApplicationContext<CapApplication>()
    private val relay =
        FixtureRelay(
            InstrumentationRegistry.getArguments().getString("capFixtureUrl")
                ?: "http://localhost:4310"
        )
    private val richie = "0f3a5c2e-6b4d-4a7f-9e1c-2d3b4a5c6d7e:user_richie"
    private val id = checkNotNull(CapId.parse("cap_london"))

    private var scenario: ActivityScenario<MainActivity>? = null
    private lateinit var models: CapDetailModels
    private lateinit var sessions: SessionHolder

    @Before
    fun forgetEverything() {
        app.services.vault.clear()
        runBlocking { app.services.cache.removeAll() }
        relay.editDuration = DEMO_SECONDS
    }

    @After
    fun closeTheApp() {
        scenario?.close()
        relay.close()
        app.services.vault.clear()
        runBlocking { app.services.cache.removeAll() }
    }

    private fun await(signal: () -> Boolean) {
        val resource =
            object : IdlingResource {
                override val isIdleNow: Boolean
                    get() = signal()
            }
        compose.registerIdlingResource(resource)
        try {
            compose.waitForIdle()
        } finally {
            compose.unregisterIdlingResource(resource)
        }
    }

    private fun openEditor(): EditorModel {
        scenario =
            ActivityScenario.launch<MainActivity>(
                    Intent(Intent.ACTION_VIEW, Uri.parse("cap://s/cap_london"))
                        .setClass(app, MainActivity::class.java)
                        .putExtra(LaunchArguments.API_BASE_URL, relay.origin)
                        .putExtra(LaunchArguments.DEBUG_SESSION, richie)
                )
                .onActivity {
                    models = ViewModelProvider(it)[CapDetailModels::class.java]
                    sessions = ViewModelProvider(it)[SessionHolder::class.java]
                }
        await { sessions.session != null }
        lateinit var detail: CapDetailModel
        checkNotNull(scenario).onActivity {
            detail = models.model(Route.Cap(id.rawValue), checkNotNull(sessions.session))
        }
        await { detail.content is CapDetailModel.Content.Loaded }
        compose.onNode(hasText("Share") and hasClickAction()).performClick()
        compose.onNode(hasText("Edit") and hasClickAction()).performClick()
        await { models.editorPreview(id) != null }
        lateinit var editor: EditorModel
        checkNotNull(scenario).onActivity {
            val state = CapEditState(CapEditState.Status.AVAILABLE, DEMO_SECONDS, hasEdits = false)
            editor = models.editor(id, "", state)
        }
        await { editor.phase == EditorModel.Phase.Ready }
        return editor
    }

    private fun tapTimeline(fraction: Float) {
        compose.onNode(hasTestTag("editor-timeline")).performTouchInput {
            click(percentOffset(fraction, 0.5f))
        }
    }

    private fun split(editor: EditorModel) {
        tapTimeline(0.33f)
        await { editor.canSplit }
        compose.onNode(hasContentDescription("Split")).performClick()
    }

    private val secondClip = hasContentDescription("Clip 2", substring = true)

    @Test
    fun theToolbarSitsAboveTheNavigationBar() {
        openEditor()

        val undo = compose.onNode(hasContentDescription("Undo")).fetchSemanticsNode().boundsInWindow
        var limit = 0f
        var buttonHeight = 0f
        checkNotNull(scenario).onActivity { activity ->
            val root = activity.window.decorView
            val insets = checkNotNull(ViewCompat.getRootWindowInsets(root))
            limit =
                (root.height - insets.getInsets(WindowInsetsCompat.Type.navigationBars()).bottom)
                    .toFloat()
            buttonHeight = 48 * activity.resources.displayMetrics.density
        }
        assertTrue(undo.bottom <= limit)
        assertEquals(buttonHeight, undo.height, 1f)
    }

    @Test
    fun splitMakesASecondClip() {
        val editor = openEditor()

        split(editor)

        compose.onNode(secondClip).assertExists()
        assertEquals(2, editor.timeline.clips.size)
    }

    @Test
    fun deleteRemovesTheSelectedClip() {
        val editor = openEditor()
        split(editor)

        tapTimeline(0.1f)
        await { editor.canDelete }
        compose.onNode(hasContentDescription("Delete")).performClick()

        compose.onNode(secondClip).assertDoesNotExist()
        assertEquals(1, editor.timeline.clips.size)
    }

    @Test
    fun undoRestoresTheDeletedClip() {
        val editor = openEditor()
        split(editor)
        tapTimeline(0.1f)
        await { editor.canDelete }
        compose.onNode(hasContentDescription("Delete")).performClick()

        compose.onNode(hasContentDescription("Undo")).performClick()

        compose.onNode(secondClip).assertExists()
        assertEquals(2, editor.timeline.clips.size)
    }

    @Test
    fun theEditorCoversTheLibraryInTwoPanes() {
        val window = app.resources.configuration
        assumeTrue(window.screenWidthDp >= 600 && window.screenHeightDp >= 480)
        openEditor()

        compose.onNode(hasText("My Caps") and isHeading()).assertDoesNotExist()

        compose.onNode(hasText("Cancel") and hasClickAction()).performClick()
        compose.onNode(hasText("My Caps") and isHeading()).assertIsDisplayed()
        compose.onNode(hasContentDescription("Split")).assertDoesNotExist()
    }

    @Test
    fun theLibraryKeepsItsPlaceAfterTheEditorInTwoPanes() {
        val window = app.resources.configuration
        assumeTrue(window.screenWidthDp >= 600 && window.screenHeightDp >= 480)
        openEditor()
        compose.onNode(hasText("Cancel") and hasClickAction()).performClick()
        compose.onNode(hasTestTag("library")).performScrollToNode(hasText(FAR_DOWN))
        compose.onNode(hasText(FAR_DOWN)).assertIsDisplayed()

        compose.onNode(hasText("Share") and hasClickAction()).performClick()
        compose.onNode(hasText("Edit") and hasClickAction()).performClick()
        compose.onNode(hasText("My Caps") and isHeading()).assertDoesNotExist()
        compose.onNode(hasText("Cancel") and hasClickAction()).performClick()

        compose.onNode(hasText(FAR_DOWN)).assertIsDisplayed()
    }

    @Test
    fun saveSendsTheKeptRanges() {
        val editor = openEditor()
        split(editor)
        tapTimeline(0.1f)
        await { editor.canDelete }
        compose.onNode(hasContentDescription("Delete")).performClick()
        val kept = editor.timeline.keepRanges.single()

        compose.onNode(hasContentDescription("Save")).performClick()
        await { checkNotNull(sessions.session).toasts.current.value?.message == SAVING }

        compose.onNode(hasText(SAVING)).assertIsDisplayed()
        val body = JSONObject(checkNotNull(relay.bodies["POST /api/mobile/caps/cap_london/edit"]))
        assertEquals(DEMO_SECONDS, body.getDouble("sourceDuration"), 0.0)
        val ranges = body.getJSONArray("keepRanges")
        assertEquals(1, ranges.length())
        assertEquals(kept.start, ranges.getJSONObject(0).getDouble("start"), 0.0)
        assertEquals(kept.end, ranges.getJSONObject(0).getDouble("end"), 0.0)
        compose.onNode(hasContentDescription("Split")).assertDoesNotExist()
    }

    @Test
    fun aSaveFinishesAfterTheActivityIsRecreated() {
        val editor = openEditor()
        split(editor)
        val hold = FixtureRelay.Hold()
        relay.editHold = hold

        compose.onNode(hasContentDescription("Save")).performClick()
        await { hold.isHolding }
        checkNotNull(scenario).recreate()
        hold.release()
        await { checkNotNull(sessions.session).toasts.current.value?.message == SAVING }

        compose.onNode(hasText(SAVING)).assertIsDisplayed()
        compose.onNode(hasContentDescription("Split")).assertDoesNotExist()
    }

    @Test
    fun aPreviewThatCantPlayKeepsItsSurfaceForTheNextBuild() {
        relay.refusesMedia = true
        val editor = openEditor()
        await { editor.previewUnavailable }

        compose.onNode(hasText("This video can't play right now.")).assertIsDisplayed()
        compose.onNode(hasTestTag("editor-preview")).assertExists()
    }

    @Test
    fun aPreviewThatCantPlayStillSplitsAndDeletes() {
        relay.refusesMedia = true
        val editor = openEditor()
        await { editor.previewUnavailable }
        compose.onNode(hasText("This video can't play right now.")).assertIsDisplayed()

        split(editor)
        compose.onNode(secondClip).assertExists()
        tapTimeline(0.1f)
        await { editor.canDelete }
        compose.onNode(hasContentDescription("Delete")).performClick()

        compose.onNode(secondClip).assertDoesNotExist()
        assertEquals(1, editor.timeline.clips.size)
    }

    @Test
    fun cancelWithChangesAsksToDiscardThem() {
        val editor = openEditor()
        split(editor)

        compose.onNode(hasText("Cancel")).performClick()
        compose.onNode(hasText("Discard your changes?")).assertIsDisplayed()
        compose.onNode(hasText("Keep editing")).performClick()
        compose.onNode(hasContentDescription("Split")).assertIsDisplayed()

        compose.onNode(hasText("Cancel")).performClick()
        compose.onNode(hasText("Discard changes")).performClick()

        compose.onNode(hasContentDescription("Split")).assertDoesNotExist()
        compose.onNode(hasText("Discard your changes?")).assertDoesNotExist()
    }

    @Test
    fun cancelWithoutChangesClosesAtOnce() {
        openEditor()

        compose.onNode(hasText("Cancel")).performClick()

        compose.onNode(hasText("Discard your changes?")).assertDoesNotExist()
        compose.onNode(hasContentDescription("Split")).assertDoesNotExist()
    }

    private companion object {
        const val DEMO_SECONDS = 12.0
        const val FAR_DOWN = "Bug report: export stalls at 99%"
        const val SAVING = "Saving your edit. Your Cap updates in a moment."
    }
}
