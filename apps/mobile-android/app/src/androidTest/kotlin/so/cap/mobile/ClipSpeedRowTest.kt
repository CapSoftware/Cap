package so.cap.mobile

import android.content.Intent
import androidx.activity.compose.setContent
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.assertTextContains
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import androidx.compose.ui.unit.dp
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import kotlinx.coroutines.MainScope
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import so.cap.kit.EditRange
import so.cap.kit.StudioProject
import so.cap.kit.StudioRecording
import so.cap.kit.StudioTrack
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.features.studio.StudioEditorModel
import so.cap.mobile.features.studio.StudioSelectionRow
import so.cap.mobile.features.studio.TimelineSelection

@RunWith(AndroidJUnit4::class)
class ClipSpeedRowTest {
    @get:Rule val compose = createEmptyComposeRule()

    private val app = ApplicationProvider.getApplicationContext<CapApplication>()
    private val model =
        StudioEditorModel(
            StudioProject(
                id = "project",
                title = "Walkthrough",
                createdAt = 0,
                recording = StudioRecording(duration = 12.0, screen = StudioTrack(1080, 2340)),
            ),
            MainScope(),
        ) {}

    private fun showing(test: () -> Unit) {
        val intent = Intent(app, GalleryActivity::class.java)
        ActivityScenario.launch<GalleryActivity>(intent).use { scenario ->
            scenario.onActivity {
                it.setContent {
                    CapTheme(darkTheme = true) {
                        val row = Modifier.fillMaxWidth().height(72.dp)
                        StudioSelectionRow(model, TimelineSelection.Clip(0), row)
                    }
                }
            }
            compose.onNodeWithTag("studio-speed").performClick()
            test()
        }
    }

    @Test
    fun oneTapSetsTheClipsSpeed() = showing {
        compose.onNodeWithTag("studio-speed-quiet").assertDoesNotExist()
        compose.onNodeWithTag("studio-speed-2.0").performClick()

        compose.onNodeWithTag("studio-speed-2.0").assertIsSelected()
        compose.runOnIdle { assertEquals(6.0, model.timeline.outputDuration, 1e-9) }
    }

    @Test
    fun theQuietPartsPlayFastAndNothingIsCut() {
        model.quietParts = listOf(EditRange(2.0, 6.0))
        showing {
            compose
                .onNodeWithTag("studio-speed-quiet")
                .assertTextContains("Saves 3 seconds")
                .performClick()

            compose.onNodeWithTag("studio-speed-quiet").assertDoesNotExist()
            compose.runOnIdle {
                assertEquals(
                    listOf(EditRange(0.0, 2.0), EditRange(2.0, 6.0, 4.0), EditRange(6.0, 12.0)),
                    model.timeline.clips,
                )
                model.undo()
                assertEquals(12.0, model.timeline.outputDuration, 1e-9)
            }
        }
    }
}
