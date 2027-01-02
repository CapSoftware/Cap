package so.cap.mobile

import android.content.Intent
import androidx.activity.compose.setContent
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.test.SemanticsNodeInteraction
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.click
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.performTouchInput
import androidx.lifecycle.lifecycleScope
import androidx.media3.common.util.UnstableApi
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import androidx.test.espresso.Espresso
import androidx.test.ext.junit.runners.AndroidJUnit4
import kotlin.math.abs
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import so.cap.kit.BackgroundConfiguration
import so.cap.kit.BackgroundSource
import so.cap.kit.EditRange
import so.cap.kit.HiddenArea
import so.cap.kit.HideBox
import so.cap.kit.HideKey
import so.cap.kit.HideStyle
import so.cap.kit.Rgb
import so.cap.kit.StudioProject
import so.cap.kit.StudioRecording
import so.cap.kit.StudioTrack
import so.cap.mobile.app.ToastCenter
import so.cap.mobile.app.UploadCenter
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.features.studio.OFFERS_HIDE
import so.cap.mobile.features.studio.StudioBatchResult
import so.cap.mobile.features.studio.StudioDelivery
import so.cap.mobile.features.studio.StudioExportState
import so.cap.mobile.features.studio.StudioRoute

/** Hiding by hand in the real editor, on a recording of a list that scrolls up by four rows. */
@UnstableApi
@RunWith(AndroidJUnit4::class)
class HideEditorTest {
    @get:Rule(order = FreshAppState.OUTERMOST) val fresh = FreshAppState()
    @get:Rule val compose = createEmptyComposeRule()

    private val app = ApplicationProvider.getApplicationContext<CapApplication>()
    private lateinit var id: String
    private lateinit var toasts: ToastCenter

    @Before
    fun record() {
        val projects = app.services.studioProjects
        id = projects.create()
        listVideo(projects.screen(id), ROWS, SECONDS) { time ->
            (time / SECONDS * 4 * LIST_ROW).toInt()
        }
        projects.save(
            StudioProject(
                id = id,
                title = "Hide",
                createdAt = 0,
                recording =
                    StudioRecording(SECONDS.toDouble(), StudioTrack(LIST_WIDTH, LIST_HEIGHT)),
                clips = listOf(EditRange(0.0, SECONDS.toDouble())),
                background = BackgroundConfiguration(BackgroundSource.None, 0.0, 0.0, 0.0),
                zoomsSuggested = true,
            )
        )
    }

    @After
    fun removeProjects() {
        app.services.studioProjects.removeAll()
    }

    private val hidden: List<HiddenArea>
        get() = checkNotNull(app.services.studioProjects.load(id)).hidden

    private fun hiding(test: SemanticsNodeInteraction.() -> Unit) =
        editing(offersHide = true) {
            openHide()
            compose.onNodeWithTag("hide-stage").test()
        }

    private fun openHide() {
        compose.onNodeWithTag("studio-tool-hide").performScrollTo().performClick()
    }

    private fun editing(offersHide: Boolean = OFFERS_HIDE, test: () -> Unit) {
        val services = app.services
        val intent = Intent(app, GalleryActivity::class.java)
        ActivityScenario.launch<GalleryActivity>(intent).use { scenario ->
            scenario.onActivity {
                val uploads = UploadCenter(services, it)
                toasts = ToastCenter(it.lifecycleScope)
                it.setContent {
                    CapTheme {
                        StudioRoute(
                            id,
                            services.studioProjects,
                            services.media,
                            uploads,
                            toasts,
                            services.speechModels,
                            {},
                            offersHide,
                        )
                    }
                }
            }
            compose.waitUntil(OPENING_MILLIS) {
                compose.onAllNodesWithTag("studio-tool-zoom").fetchSemanticsNodes().isNotEmpty()
            }
            test()
        }
    }

    @Test
    fun aVideoWithNothingHiddenIsNotOfferedHide() = editing {
        compose.onAllNodesWithTag("studio-tool-hide").assertCountEquals(0)
    }

    @Test
    fun aVideoThatAlreadyHidesSomethingKeepsItAndTheToolToChangeIt() {
        val projects = app.services.studioProjects
        val box = HideBox(0.2, 0.4, 0.45, 0.05)
        val area =
            HiddenArea(
                "a",
                0.0,
                SECONDS.toDouble(),
                listOf(HideKey(0.0, box, placed = true)),
                HideStyle.SOLID,
                Rgb(9, 99, 199),
            )
        projects.save(checkNotNull(projects.load(id)).copy(hidden = listOf(area)))
        editing {
            openHide()
            compose.onNodeWithTag("hide-stage").assertIsDisplayed()
            compose.onNodeWithTag("hidden-area-1").assertExists()
            assertEquals("a", hidden.single().id)
        }
    }

    private fun followed(changed: (HiddenArea) -> Boolean = { true }) =
        compose.waitUntil(FOLLOWING_MILLIS) {
            hidden.singleOrNull()?.let { !it.needsFollowing && changed(it) } == true
        }

    private fun at(x: Double, row: Double) =
        Offset(x.toFloat(), (row * LIST_ROW / LIST_HEIGHT).toFloat())

    private fun SemanticsNodeInteraction.drag(from: Offset, to: Offset) = performTouchInput {
        down(Offset(from.x * width, from.y * height))
        for (step in 1..8) moveTo(
            Offset(
                (from.x + (to.x - from.x) * step / 8) * width,
                (from.y + (to.y - from.y) * step / 8) * height,
            )
        )
        up()
    }

    @Test
    fun aBoxDrawnOverARowFollowsItUpThePageAndIsUndoneInOneStep() = hiding {
        drag(at(0.2, 7.1), at(0.8, 7.9))
        followed()
        val area = hidden.single()
        assertEquals(0.0, area.start, 0.05)
        assertEquals(SECONDS.toDouble(), area.end, 0.05)
        assertTrue(area.lost.toString(), area.lost.isEmpty())
        val moved = area.boxAt(SECONDS - 0.1).y - area.boxAt(0.0).y
        val scrolled = -4.0 * LIST_ROW / LIST_HEIGHT
        assertTrue("moved $moved of $scrolled", abs(moved - scrolled) < 0.12 * abs(scrolled))
        compose.onNodeWithTag("hidden-area-1").assertExists()
        compose.onNode(hasContentDescription("Undo hiding it")).performClick()
        compose.waitUntil { hidden.isEmpty() }
    }

    @Test
    fun anExportAskedForRightAfterDrawingABoxGoesOnWhenTheEditorCloses() {
        val exports = app.services.studioExports
        hiding {
            drag(at(0.2, 7.1), at(0.8, 7.9))
            compose.onNodeWithTag("studio-export").performClick()
            compose.onNodeWithTag("export-save").performClick()
            compose.runOnIdle { assertTrue(exports.state.value is StudioExportState.Running) }
            Espresso.pressBack()
            val said = compose.runOnIdle { toasts.current.value?.message }
            assertEquals(app.getString(R.string.export_goes_on), said)
        }

        compose.waitUntil(FOLLOWING_MILLIS) { exports.state.value is StudioExportState.Finished }
        val finished = exports.state.value as StudioExportState.Finished
        assertTrue(finished.result is StudioBatchResult.Done)
        assertEquals(StudioDelivery.Phone, finished.delivery)
        compose.runOnUiThread { exports.seen() }
    }

    @Test
    fun aTapOnALineOfTextHidesItAndTheStyleRowChangesHow() = hiding {
        compose.waitUntil(FOLLOWING_MILLIS) {
            performTouchInput { click(at(0.35, 6.4).let { Offset(it.x * width, it.y * height) }) }
            hidden.isNotEmpty()
        }
        val box = hidden.single().boxAt(0.0)
        assertTrue("$box", box.height < 0.6 * LIST_ROW / LIST_HEIGHT && box.width in 0.1..0.7)
        compose.onNodeWithTag("hide-style").performClick()
        compose.onNodeWithText("Solid").performClick()
        compose.waitUntil { hidden.single().style == HideStyle.SOLID }
        compose.onNodeWithTag("hide-colour").assertIsDisplayed()
        compose.onNodeWithTag("hide-remove").performClick()
        compose.waitUntil { hidden.isEmpty() }
        compose.onAllNodesWithTag("hidden-area-1").assertCountEquals(0)
    }

    @Test
    fun aBoxIsMovedByItsMiddleAndResizedByItsCorner() = hiding {
        drag(at(0.3, 4.0), at(0.7, 6.0))
        followed()
        val drawn = hidden.single().boxAt(0.0)
        drag(at(0.5, 5.0), at(0.5, 8.0))
        followed { it.boxAt(0.0) != drawn }
        val moved = hidden.single().boxAt(0.0)
        assertEquals(drawn.width, moved.width, 0.01)
        assertEquals(drawn.height, moved.height, 0.01)
        assertTrue("$drawn then $moved", moved.y - drawn.y > 0.18)
        drag(
            Offset(moved.right.toFloat(), moved.bottom.toFloat()),
            Offset(moved.right.toFloat() - 0.1f, moved.bottom.toFloat() + 0.1f),
        )
        followed { it.boxAt(0.0) != moved }
        val resized = hidden.single().boxAt(0.0)
        assertEquals(moved.x, resized.x, 0.01)
        assertEquals(moved.y, resized.y, 0.01)
        assertTrue("$moved then $resized", resized.width < moved.width - 0.05)
        assertTrue("$moved then $resized", resized.height > moved.height + 0.05)
    }

    private companion object {
        const val SECONDS = 3
        const val ROWS = 20
        const val OPENING_MILLIS = 20_000L
        const val FOLLOWING_MILLIS = 30_000L
    }
}
