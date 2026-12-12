package so.cap.mobile

import android.content.Intent
import androidx.activity.compose.setContent
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import java.io.File
import kotlinx.coroutines.MainScope
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import so.cap.kit.StudioProject
import so.cap.kit.StudioRecording
import so.cap.kit.StudioTrack
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.features.studio.ExportQuality
import so.cap.mobile.features.studio.StudioEditorModel
import so.cap.mobile.features.studio.StudioExportContent
import so.cap.mobile.features.studio.StudioExportHandle
import so.cap.mobile.features.studio.StudioExportModel

@RunWith(AndroidJUnit4::class)
class StudioExportSheetTest {
    @get:Rule(order = FreshAppState.OUTERMOST) val fresh = FreshAppState()
    @get:Rule val compose = createEmptyComposeRule()

    private val app = ApplicationProvider.getApplicationContext<CapApplication>()
    private val editor = StudioEditorModel(sampleProject(), MainScope()) {}
    private val exports = StudioExportModel(editor)

    private fun showing(
        onExport: () -> Unit = {},
        onUpload: () -> Unit = {},
        onShare: () -> Unit = {},
        onSave: () -> Unit = {},
        test: () -> Unit,
    ) {
        val intent = Intent(app, GalleryActivity::class.java)
        ActivityScenario.launch<GalleryActivity>(intent).use { scenario ->
            scenario.onActivity {
                it.setContent {
                    CapTheme(darkTheme = true) {
                        StudioExportContent(
                            exports = exports,
                            duration = "0:42",
                            onExport = onExport,
                            onUpload = onUpload,
                            onShare = onShare,
                            onSave = onSave,
                        )
                    }
                }
            }
            test()
        }
    }

    @Test
    fun choicesUseTheLargeQualityPickerAndExactExportAction() {
        exports.open()
        var begun = 0

        showing(onExport = { begun++ }) {
            compose.onNodeWithText("720p").assertExists()
            compose.onNodeWithText("1080p").assertExists()
            compose.onNodeWithTag("export-quality-full_hd").assertIsSelected()
            compose
                .onNodeWithText("Renders on this phone. Nothing uploads until you say so.")
                .assertExists()
            compose.onNodeWithTag("export-quality-hd").performClick().assertIsSelected()
            compose.runOnIdle { assertEquals(ExportQuality.HD, exports.quality) }
            compose.onNodeWithText("Export 0:42").performClick()
            compose.runOnIdle { assertEquals(1, begun) }
        }
    }

    @Test
    fun exportingShowsTheReportedPercentAndCancelReturnsToChoices() {
        var cancelled = 0
        exports.open()
        exports.start { StudioExportHandle { cancelled++ } }
        exports.progressed(0.62f)

        showing {
            compose.onNodeWithText("62%").assertExists()
            compose.onNodeWithText("Rendering 0:42 at 1080p. Keep Cap open.").assertExists()
            compose.onNodeWithTag("export-progress").assertExists()
            compose.onNodeWithText("Cancel").performClick()
            compose.runOnIdle { assertEquals(StudioExportModel.Stage.EXPORTING, exports.stage) }
            compose.onNodeWithTag("export-continue").performClick()
            compose.runOnIdle { assertEquals(StudioExportModel.Stage.EXPORTING, exports.stage) }
            compose.onNodeWithTag("export-cancel").assertIsDisplayed().performClick()
            compose.onNodeWithTag("export-confirm-cancel").performClick()
            compose.runOnIdle {
                assertEquals(1, cancelled)
                assertEquals(StudioExportModel.Stage.CHOOSING, exports.stage)
            }
            compose.onNodeWithText("Export 0:42").assertExists()
        }
    }

    @Test
    fun doneShowsTheDurationAndEveryDeliveryAction() {
        val file = File(app.cacheDir, "done.mp4")
        var uploads = 0
        var shares = 0
        var saves = 0
        exports.open()
        exports.start { StudioExportHandle {} }
        exports.finished(file)

        showing(
            onUpload = { uploads++ },
            onShare = { shares++ },
            onSave = { saves++ },
        ) {
            compose.onNodeWithText("0:42").assertExists()
            compose
                .onNodeWithText("Rendered on this phone. Save to gallery to keep a copy.")
                .assertExists()
            compose.onNodeWithText("Upload to Cap and copy the link").performClick()
            compose.onNodeWithText("Share").performClick()
            compose.onNodeWithText("Save to gallery").performClick()
            compose.runOnIdle {
                assertEquals(1, uploads)
                assertEquals(1, shares)
                assertEquals(1, saves)
            }
        }
    }

    @Test
    fun theDoneActionClosesBackToTheEditor() {
        exports.open()

        showing {
            compose.onNodeWithTag("export-done").performClick()
            compose.runOnIdle { assertFalse(exports.isOpen) }
        }
    }

    private fun sampleProject(): StudioProject =
        StudioProject(
            id = "project",
            title = "Walkthrough",
            createdAt = 0,
            recording =
                StudioRecording(
                    duration = 42.0,
                    screen = StudioTrack(1080, 2340),
                    camera = StudioTrack(720, 1280),
                    microphone = true,
                ),
        )
}
