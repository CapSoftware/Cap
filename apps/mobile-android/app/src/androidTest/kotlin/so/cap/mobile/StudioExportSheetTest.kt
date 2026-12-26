package so.cap.mobile

import android.content.Intent
import android.text.format.Formatter
import androidx.activity.compose.setContent
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.getUnclippedBoundsInRoot
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.height
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import java.io.File
import kotlinx.coroutines.MainScope
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import so.cap.kit.ExportSize
import so.cap.kit.SocialAspect
import so.cap.mobile.app.UploadJob
import so.cap.mobile.app.UploadPhase
import so.cap.mobile.designsystem.CapMediaTheme
import so.cap.mobile.features.studio.ExportActions
import so.cap.mobile.features.studio.ExportDestination
import so.cap.mobile.features.studio.ExportFormat
import so.cap.mobile.features.studio.ExportQuality
import so.cap.mobile.features.studio.ExportQualityChoice
import so.cap.mobile.features.studio.StudioEditorModel
import so.cap.mobile.features.studio.StudioExportHandle
import so.cap.mobile.features.studio.StudioExportModel
import so.cap.mobile.features.studio.StudioExportSheet
import so.cap.mobile.features.studio.StudioStills
import so.cap.mobile.features.studio.headerSizes

@RunWith(AndroidJUnit4::class)
class StudioExportSheetTest {
    @get:Rule(order = FreshAppState.OUTERMOST) val fresh = FreshAppState()
    @get:Rule val compose = createEmptyComposeRule()
    private val app = ApplicationProvider.getApplicationContext<CapApplication>()
    private val editor = StudioEditorModel(sampleStudioProject(), MainScope()) {}
    private val exports =
        StudioExportModel(
            editor,
            sizeOf = { aspect, quality ->
                ExportSize(quality.shortEdge * 20_000L, exact = aspect == null)
            },
        ) {
            true
        }

    private val asked = mutableListOf<ExportDestination>()
    private var links = 0
    private var copies = 0
    private var saves = 0

    private fun showing(
        height: Dp = 320.dp,
        width: Dp = 412.dp,
        failure: String? = null,
        test: () -> Unit,
    ) {
        ActivityScenario.launch<GalleryActivity>(Intent(app, GalleryActivity::class.java)).use {
            scenario ->
            scenario.onActivity {
                it.setContent {
                    CapMediaTheme {
                        Column(Modifier.size(width, height)) {
                            ExportQualityChoice(
                                exports,
                                headerSizes(width),
                                Modifier.padding(start = 56.dp, end = 16.dp),
                            )
                            StudioExportSheet(
                                editor,
                                exports,
                                StudioStills.NONE,
                                ExportActions(
                                    onExport = { to -> asked += to },
                                    onLink = { links++ },
                                    onSave = { saves++ },
                                    onCopyLink = { copies++ },
                                    onShare = {},
                                ),
                                failure = failure,
                            )
                        }
                    }
                }
            }
            test()
        }
    }

    private fun finish(vararg names: String) {
        exports.start { StudioExportHandle {} }
        exports.finished(names.map { File(app.cacheDir, it) })
    }

    @Test
    fun oneTapSaysWhereTheVideoGoes() {
        exports.open()
        showing {
            compose.onNodeWithTag("export-link").performClick()
            compose.onNodeWithTag("export-save").performClick()
            compose.runOnIdle {
                assertEquals(listOf(ExportDestination.LINK, ExportDestination.PHONE), asked)
            }
        }
    }

    @Test
    fun theSizeIsShownForEachQualityAndFollowsTheShape() {
        exports.open()
        showing {
            compose.onNodeWithText("1080p, ${size(21_600_000)}").assertIsSelected()
            compose.onNodeWithText("720p, ${size(14_400_000)}").performClick()
            compose.runOnIdle { assertEquals(ExportQuality.HD, exports.quality) }
            compose.onNodeWithTag("export-shape-square").performScrollTo().performClick()
            compose.runOnIdle {
                assertEquals(ExportFormat.SQUARE, exports.format)
                assertEquals(SocialAspect.SQUARE, editor.reframe)
            }
            compose.onNodeWithText("720p, about ${size(14_400_000)}").assertIsSelected()
        }
    }

    private fun size(bytes: Long) = Formatter.formatShortFileSize(app, bytes)

    @Test
    fun everyShapeKeepsItsNameOnASmallScreen() {
        exports.open()
        showing(height = 206.dp) {
            val name =
                compose
                    .onNodeWithText("Original", useUnmergedTree = true)
                    .getUnclippedBoundsInRoot()
            val buttons = compose.onNodeWithTag("export-save").getUnclippedBoundsInRoot()
            assertTrue("$name $buttons", name.height >= 17.dp && name.bottom <= buttons.top)
        }
    }

    @Test
    fun bothSizesStayInOneLineOnASmallScreen() {
        exports.open()
        exports.choose(ExportFormat.SQUARE)
        showing(width = 360.dp) {
            compose.onNodeWithText("720p, ~${size(14_400_000)}").assertIsDisplayed()
            compose.onNodeWithText("1080p, ~${size(21_600_000)}").assertIsDisplayed()
            val choice = compose.onNodeWithTag("export-quality").getUnclippedBoundsInRoot()
            assertTrue("$choice", choice.height < 60.dp)
            compose.onNodeWithTag("export-size").assertDoesNotExist()
        }
    }

    @Test
    fun threeVideosAreSavedAndHaveNoSingleLink() {
        exports.open()
        exports.choose(ExportFormat.ALL)
        showing {
            compose.onNodeWithTag("export-link").assertDoesNotExist()
            compose.onNodeWithTag("export-save").assertIsDisplayed()
        }
    }

    @Test
    fun whatWentWrongIsShownOnTheChoicesWithTheButtonsStillInView() {
        exports.open()
        showing(height = 240.dp, failure = "This phone can't encode video at this size.") {
            compose.onNodeWithTag("export-failure").assertIsDisplayed()
            compose.onNodeWithTag("export-link").assertIsDisplayed()
        }
    }

    @Test
    fun exportingShowsTheReportedPercentAndStopReturnsToTheChoices() {
        exports.open()
        exports.start { StudioExportHandle {} }
        exports.progressed(0, 0.62f, 24)
        showing(height = 160.dp) {
            compose.onNodeWithText("62%").assertIsDisplayed()
            compose.onNodeWithText("About 30 seconds left").assertIsDisplayed()
            compose.onNodeWithTag("export-stop").performClick()
            compose.runOnIdle { assertEquals(StudioExportModel.Stage.CHOOSING, exports.stage) }
        }
    }

    @Test
    fun exportingAllThreeSaysWhichOneAndPutsItOnThePicture() {
        exports.open()
        exports.choose(ExportFormat.ALL)
        exports.start { StudioExportHandle {} }
        exports.progressed(1, 0.5f)
        showing(height = 160.dp) {
            compose.onNodeWithText("50%").assertIsDisplayed()
            compose.onNodeWithText("1:1, 2 of 3").assertIsDisplayed()
            compose.runOnIdle { assertEquals(SocialAspect.SQUARE, editor.reframe) }
        }
    }

    @Test
    fun aFinishedVideoOffersALinkAndACopy() {
        exports.open()
        finish("done.mp4")
        showing(height = 160.dp) {
            compose.onNodeWithText("Your video is ready").assertIsDisplayed()
            compose.onNodeWithText("Get link").performClick()
            compose.onNodeWithText("Save to phone").performClick()
            compose.runOnIdle {
                assertEquals(1, links)
                assertEquals(1, saves)
            }
        }
    }

    @Test
    fun theLinkCanBeCopiedWhileTheVideoIsStillUploading() {
        val job = UploadJob("done.mp4")
        exports.open()
        finish("done.mp4")
        exports.uploading(job)
        showing(height = 160.dp) {
            compose.onNodeWithTag("export-copy").assertIsNotEnabled()
            compose.runOnIdle {
                job.shareUrl = "https://cap.so/s/one"
                job.phase = UploadPhase.Uploading(0.42)
            }
            compose.onNodeWithText("Your link is ready").assertIsDisplayed()
            compose.onNodeWithTag("export-copy").assertIsEnabled().performClick()
            compose.runOnIdle { assertEquals(1, copies) }
        }
    }

    @Test
    fun aStoppedUploadCanBeTriedAgain() {
        val job = UploadJob("done.mp4")
        job.phase = UploadPhase.Failed("No connection.")
        exports.open()
        finish("done.mp4")
        exports.uploading(job)
        showing(height = 160.dp) {
            compose.onNodeWithText("No connection.").assertIsDisplayed()
            compose.onNodeWithText("Try again").performClick()
            compose.runOnIdle { assertEquals(1, links) }
        }
    }

    @Test
    fun aSavedVideoSaysSoAndStillOffersALink() = runBlocking {
        exports.open()
        finish("done.mp4")
        exports.save(exports.files)
        showing(height = 160.dp) {
            compose.onNodeWithText("Saved to your phone").assertIsDisplayed()
            compose.onNodeWithTag("export-save").assertDoesNotExist()
            compose.onNodeWithTag("export-link").assertIsDisplayed()
        }
    }
}
