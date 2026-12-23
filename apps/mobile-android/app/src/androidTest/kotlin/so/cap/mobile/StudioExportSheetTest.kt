package so.cap.mobile

import android.content.Intent
import androidx.activity.compose.setContent
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.height
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.assertTextEquals
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import java.io.File
import kotlinx.coroutines.MainScope
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.features.studio.ExportFormat
import so.cap.mobile.features.studio.ExportQuality
import so.cap.mobile.features.studio.StudioBatch
import so.cap.mobile.features.studio.StudioEditorModel
import so.cap.mobile.features.studio.StudioExportContent
import so.cap.mobile.features.studio.StudioExportModel

@RunWith(AndroidJUnit4::class)
class StudioExportSheetTest {
    @get:Rule(order = FreshAppState.OUTERMOST) val fresh = FreshAppState()
    @get:Rule val compose = createEmptyComposeRule()
    private val app = ApplicationProvider.getApplicationContext<CapApplication>()
    private val editor = StudioEditorModel(sampleStudioProject(), MainScope()) {}
    private val exports = StudioExportModel(editor) { true }

    private fun showing(
        onExport: () -> Unit = {},
        height: Dp = Dp.Unspecified,
        test: () -> Unit,
    ) {
        ActivityScenario.launch<GalleryActivity>(Intent(app, GalleryActivity::class.java)).use {
            scenario ->
            scenario.onActivity {
                it.setContent {
                    CapTheme(darkTheme = true) {
                        Box(Modifier.height(height)) {
                            StudioExportContent(exports, "0:42", onExport, {}, {}, {})
                        }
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
            compose.onNodeWithTag("export-quality-full_hd").assertIsSelected()
            compose.onNodeWithTag("export-quality-hd").performClick().assertIsSelected()
            compose
                .onNodeWithText("Renders on this phone. Nothing uploads until you say so.")
                .assertExists()
            compose.onNodeWithText("Export 0:42").performClick()
            compose.runOnIdle {
                assertEquals(ExportQuality.HD, exports.quality)
                assertEquals(StudioExportModel.Stage.CHOOSING, exports.stage)
                assertEquals(1, begun)
            }
        }
    }

    @Test
    fun exportingShowsTheReportedPercentAndCancelReturnsToChoices() {
        exports.open()
        exports.start { StudioBatch(emptyList()) }
        exports.progressed(0, 0.62f)
        showing {
            compose.onNodeWithText("62%").assertExists()
            compose
                .onNodeWithText("Rendering 0:42 at 1080p. You can leave Cap, it keeps going.")
                .assertExists()
            compose.onNodeWithTag("export-progress").assertExists()
            compose.onNodeWithText("Cancel").performClick()
            compose.runOnIdle { assertEquals(StudioExportModel.Stage.EXPORTING, exports.stage) }
            compose.onNodeWithTag("export-continue").performClick()
            compose.runOnIdle { assertEquals(StudioExportModel.Stage.EXPORTING, exports.stage) }
            compose.onNodeWithTag("export-cancel").assertIsDisplayed().performClick()
            compose.onNodeWithTag("export-confirm-cancel").performClick()
            compose.runOnIdle { assertEquals(StudioExportModel.Stage.CHOOSING, exports.stage) }
        }
    }

    @Test
    fun exportingAllThreeShowsWhereEachFileIs() {
        exports.open()
        exports.choose(ExportFormat.ALL)
        exports.start { StudioBatch(emptyList()) }
        exports.progressed(1, 0.4f)
        showing {
            compose.onNodeWithTag("export-file-0").assertTextEquals("9:16", "Done")
            compose.onNodeWithTag("export-file-1").assertTextEquals("1:1", "40%")
            compose.onNodeWithTag("export-file-2").assertTextEquals("16:9", "Waiting")
        }
    }

    @Test
    fun cancelStaysInViewWhileAllThreeExportOnAShortPanel() {
        exports.open()
        exports.choose(ExportFormat.ALL)
        exports.start { StudioBatch(emptyList()) }
        exports.progressed(1, 0.4f)
        showing(height = 240.dp) {
            compose.onNodeWithTag("export-cancel").assertIsDisplayed().performClick()
            compose.runOnIdle { assertEquals(StudioExportModel.Stage.EXPORTING, exports.stage) }
            compose.onNodeWithTag("export-continue").performClick()
            compose.runOnIdle { assertEquals(StudioExportModel.Stage.EXPORTING, exports.stage) }
            compose.onNodeWithTag("export-cancel").assertIsDisplayed().performClick()
            compose.onNodeWithTag("export-confirm-cancel").performClick()
            compose.runOnIdle { assertEquals(StudioExportModel.Stage.CHOOSING, exports.stage) }
        }
    }

    @Test
    fun doneShowsTheDurationAndEveryDeliveryAction() {
        exports.open()
        exports.start { StudioBatch(emptyList()) }
        exports.finished(listOf(File(app.cacheDir, "done.mp4")))
        showing {
            compose.onNodeWithText("0:42").assertExists()
            compose
                .onNodeWithText("Rendered on this phone. Save to gallery to keep a copy.")
                .assertExists()
            compose.onNodeWithText("Upload to Cap and copy the link").assertExists()
            compose.onNodeWithText("Share").assertExists()
            compose.onNodeWithText("Save to gallery").assertExists()
        }
    }
}
