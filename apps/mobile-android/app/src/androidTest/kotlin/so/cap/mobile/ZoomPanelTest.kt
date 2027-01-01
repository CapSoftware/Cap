package so.cap.mobile

import android.content.Intent
import androidx.activity.compose.setContent
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import kotlinx.coroutines.MainScope
import org.junit.Assert.assertEquals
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
import so.cap.mobile.features.studio.ZoomPanel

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
                it.setContent { CapTheme(darkTheme = true) { ZoomPanel(model, onSuggest = {}) } }
            }
            test()
        }
    }

    @Test
    fun amountIsOnlyAvailableOnTheSelectedZoomAtItsTime() {
        showing {
            compose.onNodeWithTag("studio-zoom-amount").assertDoesNotExist()
            compose.onNodeWithTag("studio-zoom-add").assertExists()
            compose.onNodeWithText("0:01").performClick()
            compose.onNodeWithTag("studio-zoom-amount").assertExists()
            compose.runOnIdle {
                assertEquals(1.0, model.outputTime, 0.001)
                model.seek(8.0)
            }
            compose.onNodeWithTag("studio-zoom-amount").assertDoesNotExist()
            compose.onNodeWithContentDescription("Keep the suggested zoom at 0:05").assertExists()
        }
    }

    @Test
    fun keepingOneSuggestionKeepsItAndLeavesTheOtherSuggested() {
        showing {
            compose.onNodeWithContentDescription("Keep the suggested zoom at 0:01").performClick()

            compose.runOnIdle {
                assertEquals(
                    listOf(tap.copy(suggested = false), activity),
                    model.project.zoomSegments,
                )
                assertEquals(model.project, saved.last())
            }
            compose
                .onNodeWithContentDescription("Keep the suggested zoom at 0:01")
                .assertDoesNotExist()
            compose.onNodeWithContentDescription("Keep the suggested zoom at 0:05").assertExists()
        }
    }

    @Test
    fun deletingAZoomRemovesItAndUndoRestoresIt() {
        showing {
            compose.onNodeWithContentDescription("Delete zoom at 0:05").performClick()

            compose.runOnIdle {
                assertEquals(listOf(tap), model.project.zoomSegments)
                assertEquals(model.project, saved.last())
                model.undo()
                assertEquals(listOf(tap, activity), model.project.zoomSegments)
            }
            compose.onNodeWithContentDescription("Delete zoom at 0:05").assertExists()
        }
    }
}
