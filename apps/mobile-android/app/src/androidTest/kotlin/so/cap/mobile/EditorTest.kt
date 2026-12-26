package so.cap.mobile

import android.content.Intent
import android.net.Uri
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.test.IdlingResource
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.click
import androidx.compose.ui.test.hasAnyAncestor
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isDialog
import androidx.compose.ui.test.isHeading
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.compose.ui.test.percentOffset
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollToNode
import androidx.compose.ui.test.performSemanticsAction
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
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNotSame
import org.junit.Assert.assertNull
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
import so.cap.mobile.features.cap.WatchedCache
import so.cap.mobile.features.edit.EditSaves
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
        WatchedCache.clear(app)
        relay.editDuration = STORED_SECONDS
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
        chooseEdit()
        await { models.editorPreview(id) != null }
        lateinit var editor: EditorModel
        checkNotNull(scenario).onActivity {
            val state =
                CapEditState(CapEditState.Status.AVAILABLE, STORED_SECONDS, hasEdits = false)
            editor = models.editor(id, "", state)
        }
        await { editor.phase == EditorModel.Phase.Ready }
        return editor
    }

    private fun moveTo(seconds: Float) {
        compose.onNode(hasTestTag("editor-timeline")).performSemanticsAction(
            SemanticsActions.SetProgress
        ) {
            it(seconds)
        }
    }

    private fun split(editor: EditorModel) {
        moveTo(4f)
        await { editor.canSplit }
        compose.onNode(split).performClick()
    }

    /** The first part ends under the hand, so a tap just left of the middle is on it. */
    private fun removeTheFirstPart(editor: EditorModel) {
        compose.onNode(hasTestTag("editor-timeline")).performTouchInput {
            click(percentOffset(0.4f, 0.4f))
        }
        await { editor.canRemove }
        compose.onNode(hasText("Remove") and hasClickAction()).performClick()
    }

    private val split = hasText("Split") and hasClickAction()
    private val cancel = hasContentDescription("Cancel") and hasClickAction()
    private val secondClip = hasContentDescription("Part 2 of 2", substring = true)

    @Test
    fun theToolsSitAboveTheNavigationBar() {
        openEditor()

        val tool = compose.onNode(split).fetchSemanticsNode().boundsInWindow
        var limit = 0f
        var smallest = 0f
        checkNotNull(scenario).onActivity { activity ->
            val root = activity.window.decorView
            val insets = checkNotNull(ViewCompat.getRootWindowInsets(root))
            limit =
                (root.height - insets.getInsets(WindowInsetsCompat.Type.navigationBars()).bottom)
                    .toFloat()
            smallest = 48 * activity.resources.displayMetrics.density
        }
        assertTrue(tool.bottom <= limit)
        assertTrue(tool.height >= smallest)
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

        removeTheFirstPart(editor)

        compose.onNode(secondClip).assertDoesNotExist()
        assertEquals(1, editor.timeline.clips.size)
    }

    @Test
    fun theTotalIsTheLengthOfTheFileMinusTheCuts() {
        val editor = openEditor()
        await { editor.timeline.sourceDuration < STORED_SECONDS }
        assertEquals(FILE_SECONDS, editor.timeline.sourceDuration, 0.05)
        split(editor)

        removeTheFirstPart(editor)

        assertEquals(FILE_SECONDS - 4, editor.timeline.outputDuration, 0.05)
        compose.onNode(hasContentDescription("Edited length 1:06")).assertExists()
        compose.onNode(hasText("4 s shorter", substring = true)).assertExists()
    }

    @Test
    fun aRemovedPartIsPutBackFromItsMark() {
        val editor = openEditor()
        split(editor)
        removeTheFirstPart(editor)

        compose
            .onNode(hasContentDescription("Removed part", substring = true))
            .performSemanticsAction(SemanticsActions.OnClick)
        compose.onNode(hasText("Put back") and hasClickAction()).performClick()

        assertTrue(editor.timeline.isUnchanged)
        compose.onNode(hasContentDescription("Removed part", substring = true)).assertDoesNotExist()
    }

    @Test
    fun undoRestoresTheDeletedClip() {
        val editor = openEditor()
        split(editor)
        removeTheFirstPart(editor)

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

        compose.onNode(cancel).performClick()
        compose.onNode(hasText("My Caps") and isHeading()).assertIsDisplayed()
        compose.onNode(split).assertDoesNotExist()
    }

    private fun chooseEdit() {
        compose.onNode(hasContentDescription(app.getString(R.string.cap_more))).performClick()
        compose
            .onNode(hasText(app.getString(R.string.cap_action_edit)) and hasClickAction())
            .performClick()
    }

    @Test
    fun theLibraryKeepsItsPlaceAfterTheEditorInTwoPanes() {
        val window = app.resources.configuration
        assumeTrue(window.screenWidthDp >= 600 && window.screenHeightDp >= 480)
        openEditor()
        compose.onNode(cancel).performClick()
        compose.onNode(hasTestTag("library")).performScrollToNode(hasText(FAR_DOWN))
        compose.onNode(hasText(FAR_DOWN)).assertIsDisplayed()

        chooseEdit()
        compose.onNode(hasText("My Caps") and isHeading()).assertDoesNotExist()
        compose.onNode(cancel).performClick()

        compose.onNode(hasText(FAR_DOWN)).assertIsDisplayed()
    }

    @Test
    fun saveSendsTheKeptRanges() {
        val editor = openEditor()
        split(editor)
        removeTheFirstPart(editor)
        val kept = editor.timeline.keepRanges.single()

        compose.onNode(hasText("Save") and hasClickAction()).performClick()
        compose.waitUntil(UI_TIMEOUT) {
            compose.onAllNodes(hasText(SAVING)).fetchSemanticsNodes().isNotEmpty()
        }

        compose.onNode(hasText(SAVING)).assertIsDisplayed()
        assertNotNull(checkNotNull(sessions.session).editSaves.progress(id))
        assertNull(checkNotNull(sessions.session).toasts.current.value)
        val body = JSONObject(checkNotNull(relay.bodies["POST /api/mobile/caps/cap_london/edit"]))
        assertEquals(FILE_SECONDS, body.getDouble("sourceDuration"), 0.05)
        val ranges = body.getJSONArray("keepRanges")
        assertEquals(1, ranges.length())
        assertEquals(kept.start, ranges.getJSONObject(0).getDouble("start"), 0.0)
        assertEquals(kept.end, ranges.getJSONObject(0).getDouble("end"), 0.0)
        compose.onNode(split).assertDoesNotExist()
    }

    @Test
    fun aSaveFinishesAfterTheActivityIsRecreated() {
        val editor = openEditor()
        split(editor)
        removeTheFirstPart(editor)
        val hold = FixtureRelay.Hold()
        relay.editHold = hold

        compose.onNode(hasText("Save") and hasClickAction()).performClick()
        await { hold.isHolding }
        checkNotNull(scenario).recreate()
        hold.release()
        compose.waitUntil(UI_TIMEOUT) {
            compose.onAllNodes(hasText(SAVING)).fetchSemanticsNodes().isNotEmpty()
        }

        compose.onNode(hasText(SAVING)).assertIsDisplayed()
        assertNotNull(checkNotNull(sessions.session).editSaves.progress(id))
        assertNull(checkNotNull(sessions.session).toasts.current.value)
        compose.onNode(split).assertDoesNotExist()
    }

    @Test
    fun anEditThatDidNotSaveIsPickedUpFromItsMessage() {
        val editor = openEditor()
        split(editor)
        removeTheFirstPart(editor)
        val kept = editor.timeline.keepRanges

        compose.onNode(hasText("Save") and hasClickAction()).performClick()
        compose.waitUntil(UI_TIMEOUT) {
            compose.onAllNodes(hasText(EditSaves.SAVE_FAILED)).fetchSemanticsNodes().isNotEmpty()
        }
        compose.onNode(hasText("Edit") and hasClickAction()).performClick()
        compose.waitUntil(UI_TIMEOUT) {
            compose.onAllNodes(split).fetchSemanticsNodes().isNotEmpty()
        }

        lateinit var again: EditorModel
        checkNotNull(scenario).onActivity { again = models.editor(id, "", editor.state) }
        await { again.phase == EditorModel.Phase.Ready }
        assertNotSame(editor, again)
        assertEquals(kept, again.timeline.keepRanges)
        assertNull(checkNotNull(sessions.session).toasts.current.value)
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
        removeTheFirstPart(editor)

        compose.onNode(secondClip).assertDoesNotExist()
        assertEquals(1, editor.timeline.clips.size)
    }

    @Test
    fun cancelWithChangesAsksToDiscardThem() {
        val editor = openEditor()
        split(editor)
        removeTheFirstPart(editor)

        compose.onNode(cancel).performClick()
        compose.onNode(hasText("Discard your changes?")).assertIsDisplayed()
        compose.onNode(hasText("Cancel") and hasAnyAncestor(isDialog())).performClick()
        compose.onNode(split).assertIsDisplayed()

        compose.onNode(cancel).performClick()
        compose.onNode(hasText("Discard changes")).performClick()

        compose.onNode(split).assertDoesNotExist()
        compose.onNode(hasText("Discard your changes?")).assertDoesNotExist()
    }

    @Test
    fun cancelWithoutChangesClosesAtOnce() {
        openEditor()

        compose.onNode(cancel).performClick()

        compose.onNode(hasText("Discard your changes?")).assertDoesNotExist()
        compose.onNode(split).assertDoesNotExist()
    }

    private companion object {
        /** The fixture stores a length its file doesn't have. */
        const val STORED_SECONDS = 312.0
        const val FILE_SECONDS = 70.0
        const val FAR_DOWN = "Bug report: export stalls at 99%"
        const val UI_TIMEOUT = 15_000L
        const val SAVING = "Applying your edit"
    }
}
