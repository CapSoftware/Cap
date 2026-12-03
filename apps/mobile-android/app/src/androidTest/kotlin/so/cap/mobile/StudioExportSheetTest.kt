package so.cap.mobile

import android.content.Intent
import android.net.Uri
import androidx.activity.compose.setContent
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.hasAnyDescendant
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.core.content.IntentCompat
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import kotlinx.coroutines.MainScope
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import so.cap.kit.SocialAspect
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.features.studio.ExportFormat
import so.cap.mobile.features.studio.StudioBatch
import so.cap.mobile.features.studio.StudioEditorModel
import so.cap.mobile.features.studio.StudioExportContent
import so.cap.mobile.features.studio.StudioExportModel
import so.cap.mobile.features.studio.shareIntent

@RunWith(AndroidJUnit4::class)
class StudioExportSheetTest {
    @get:Rule val compose = createEmptyComposeRule()

    private val app = ApplicationProvider.getApplicationContext<CapApplication>()
    private val editor = StudioEditorModel(sampleStudioProject(), MainScope()) {}
    private val exports = StudioExportModel(editor) { true }

    private fun showing(test: () -> Unit) {
        val intent = Intent(app, GalleryActivity::class.java)
        ActivityScenario.launch<GalleryActivity>(intent).use { scenario ->
            scenario.onActivity {
                it.setContent {
                    CapTheme(darkTheme = true) {
                        StudioExportContent(
                            exports,
                            "0:42",
                            onUpload = {},
                            onShare = {},
                            onSave = {},
                        )
                    }
                }
            }
            test()
        }
    }

    @Test
    fun theSheetOpensOnTheEditorsAspectAndHidesUploadForAllThree() {
        editor.showReframe(SocialAspect.SQUARE)
        exports.open()
        val upload = app.getString(R.string.export_upload)

        showing {
            compose.onNodeWithTag("export-aspect-square").assertIsSelected()
            compose.onNodeWithText(upload).assertExists()
            compose.onNodeWithTag("export-aspect-all").performClick().assertIsSelected()
            compose.onNodeWithText(upload).assertDoesNotExist()
            compose.onNodeWithTag("export-aspect-vertical").performClick()
            compose.onNodeWithText(upload).assertExists()
            compose.runOnIdle { assertEquals(SocialAspect.VERTICAL, editor.reframe) }
        }
    }

    @Test
    fun eachFileGetsItsOwnRowWhileAllThreeRender() {
        exports.choose(ExportFormat.ALL)
        exports.start { StudioBatch(emptyList()) }
        exports.progressed(1, 0.5f)

        showing {
            compose
                .onNodeWithText(app.getString(R.string.export_rendering_count, 2, 3))
                .assertExists()
            listOf("100%", "50%", "0%").forEachIndexed { file, percent ->
                compose
                    .onNode(
                        hasTestTag("export-progress-$file") and hasAnyDescendant(hasText(percent))
                    )
                    .assertExists()
            }
        }
    }

    @Test
    fun cancellingFadesTheRowsOutUnderASingleForm() {
        exports.choose(ExportFormat.ALL)
        exports.start { StudioBatch(emptyList()) }

        showing {
            compose.waitForIdle()
            compose.mainClock.autoAdvance = false
            compose.runOnUiThread { exports.cancel() }
            compose.mainClock.advanceTimeByFrame()
            compose.mainClock.advanceTimeByFrame()

            assertEquals(
                1,
                compose.onAllNodesWithTag("export-aspect-all").fetchSemanticsNodes().size,
            )
            assertEquals(
                1,
                compose.onAllNodesWithTag("export-progress-2").fetchSemanticsNodes().size,
            )
        }
    }

    @Test
    fun sharingAllThreeSendsEveryFileInOneIntent() {
        val uris = (1..3).map { Uri.parse("content://so.cap.mobile.files/exports/$it.mp4") }

        val all = shareIntent(uris)
        val one = shareIntent(uris.take(1))

        assertEquals(Intent.ACTION_SEND_MULTIPLE, all.action)
        assertEquals(
            uris,
            IntentCompat.getParcelableArrayListExtra(all, Intent.EXTRA_STREAM, Uri::class.java),
        )
        assertEquals(Intent.ACTION_SEND, one.action)
        assertEquals(
            uris[0],
            IntentCompat.getParcelableExtra(one, Intent.EXTRA_STREAM, Uri::class.java),
        )
        listOf(all, one).forEach {
            assertEquals("video/mp4", it.type)
            assertEquals(
                Intent.FLAG_GRANT_READ_URI_PERMISSION,
                it.flags and Intent.FLAG_GRANT_READ_URI_PERMISSION,
            )
        }
    }
}
