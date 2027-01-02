package so.cap.mobile

import android.content.Intent
import androidx.activity.compose.setContent
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performSemanticsAction
import androidx.compose.ui.unit.dp
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import kotlinx.coroutines.MainScope
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import so.cap.kit.StudioProject
import so.cap.kit.StudioRecording
import so.cap.kit.StudioTrack
import so.cap.kit.ZoomCause
import so.cap.kit.ZoomSegment
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.features.studio.StudioEditorModel
import so.cap.mobile.features.studio.StudioSelectionRow
import so.cap.mobile.features.studio.TimelineSelection
import so.cap.mobile.features.studio.ZoomTray

@RunWith(AndroidJUnit4::class)
class ZoomPanelTest {
    @get:Rule(order = FreshAppState.OUTERMOST) val fresh = FreshAppState()
    @get:Rule val compose = createEmptyComposeRule()

    private val app = ApplicationProvider.getApplicationContext<CapApplication>()
    private val tap = ZoomSegment(1.0, 3.0, suggested = true, cause = ZoomCause.TAP)
    private val activity = ZoomSegment(5.0, 7.0, suggested = true, cause = ZoomCause.ACTIVITY)
    private val saved = mutableListOf<StudioProject>()
    private val model =
        StudioEditorModel(
            StudioProject(
                id = "project",
                title = "Walkthrough",
                createdAt = 0,
                recording = StudioRecording(duration = 12.0, screen = StudioTrack(1080, 2340)),
                zoomSegments = listOf(tap, activity),
                zoomsSuggested = true,
            ),
            MainScope(),
        ) {
            saved += it
        }

    private fun showing(test: () -> Unit) {
        val intent = Intent(app, GalleryActivity::class.java)
        ActivityScenario.launch<GalleryActivity>(intent).use { scenario ->
            scenario.onActivity {
                it.setContent {
                    CapTheme(darkTheme = true) {
                        val row = Modifier.fillMaxWidth().height(72.dp)
                        if (model.selection == TimelineSelection.Nothing)
                            ZoomTray(model, onSuggest = {}, frameAt = null, row)
                        else StudioSelectionRow(model, model.selection, row)
                    }
                }
            }
            test()
        }
    }

    @Test
    fun everyZoomIsListedAndTappingOneOpensItsStrength() {
        showing {
            compose.onAllNodesWithTag("studio-zoom-card").assertCountEquals(2)
            compose.onNodeWithTag("studio-zoom-add").assertExists()

            compose.onAllNodesWithTag("studio-zoom-card")[1].performClick()

            compose.onNodeWithTag("studio-zoom-amount").assertExists()
            compose.runOnIdle {
                assertEquals(TimelineSelection.Zoom(1), model.selection)
                assertTrue(model.outputTime in 5.0..7.0)
            }
            compose.onNodeWithTag("studio-back").performClick()
            compose.onAllNodesWithTag("studio-zoom-card").assertCountEquals(2)
        }
    }

    @Test
    fun changingTheStrengthIsOneUndoStep() {
        showing {
            compose.onAllNodesWithTag("studio-zoom-card")[0].performClick()

            compose.onNodeWithTag("studio-zoom-amount").performSemanticsAction(
                SemanticsActions.SetProgress
            ) {
                it(3f)
            }

            compose.runOnIdle {
                assertEquals(3.0, model.project.zoomSegments[0].amount, 0.01)
                assertEquals(model.project, saved.last())
                model.undo()
                assertEquals(listOf(tap, activity), model.project.zoomSegments)
                assertFalse(model.canUndo)
            }
        }
    }

    @Test
    fun deletingAZoomRemovesItAndUndoRestoresIt() {
        showing {
            compose.onAllNodesWithTag("studio-zoom-card")[1].performClick()
            compose.onNodeWithTag("studio-zoom-delete").performClick()

            compose.runOnIdle {
                assertEquals(listOf(tap), model.project.zoomSegments)
                assertEquals(model.project, saved.last())
                model.undo()
                assertEquals(listOf(tap, activity), model.project.zoomSegments)
            }
            compose.onAllNodesWithTag("studio-zoom-card").assertCountEquals(2)
        }
    }
}
