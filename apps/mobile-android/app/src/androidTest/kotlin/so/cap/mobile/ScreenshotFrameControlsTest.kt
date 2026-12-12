package so.cap.mobile

import android.content.Intent
import android.graphics.Color
import androidx.activity.compose.setContent
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsOff
import androidx.compose.ui.test.assertIsOn
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.core.graphics.createBitmap
import androidx.core.graphics.get
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNull
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import so.cap.kit.BackgroundConfiguration
import so.cap.kit.BackgroundSource
import so.cap.kit.Rgb
import so.cap.kit.ScreenInsets
import so.cap.kit.ScreenshotProject
import so.cap.kit.ScreenshotRect
import so.cap.mobile.features.screenshot.ScreenshotEditorModel
import so.cap.mobile.features.screenshot.ScreenshotEditorScreen
import so.cap.mobile.features.screenshot.ScreenshotImages
import so.cap.mobile.features.screenshot.renderScreenshot

@RunWith(AndroidJUnit4::class)
class ScreenshotFrameControlsTest {
    @get:Rule(order = FreshAppState.OUTERMOST) val fresh = FreshAppState()
    @get:Rule val compose = createEmptyComposeRule()

    private val app = ApplicationProvider.getApplicationContext<CapApplication>()
    private val capture =
        ScreenshotProject(
            "captured",
            400,
            800,
            background =
                BackgroundConfiguration(
                    BackgroundSource.None,
                    padding = 0.0,
                    rounding = 0.0,
                    shadow = 0.0,
                ),
            insets = ScreenInsets(400, 800, 32),
            barColor = Rgb(20, 40, 200),
        )
    private val images = ScreenshotImages.of(createBitmap(400, 800).apply { eraseColor(Color.RED) })
    private var output: ScreenshotProject? = null

    private fun showingFrame(project: ScreenshotProject, test: () -> Unit) {
        val model = ScreenshotEditorModel(project, {}, { 0.0 to 0.0 })
        ActivityScenario.launch<GalleryActivity>(Intent(app, GalleryActivity::class.java)).use {
            scenario ->
            scenario.onActivity {
                it.setContent {
                    ScreenshotEditorScreen(
                        model,
                        images,
                        onClose = {},
                        onDone = { output = model.project },
                    )
                }
            }
            compose.onNodeWithTag("screenshot-tool-style").performScrollTo().performClick()
            compose.onNodeWithText("Device frame").performScrollTo().performClick()
            test()
        }
    }

    @Test
    fun theSelectedFrameAndCleanBarReachThePreviewAndRenderer() =
        showingFrame(capture) {
            compose.onNodeWithText("None").assertIsSelected()
            compose.onNodeWithText("Phone").performScrollTo().performClick().assertIsSelected()
            compose.onNodeWithTag("screenshot-finish").performScrollTo().performClick()
            compose.onNodeWithText("Light").performClick()
            compose.onNodeWithText("Light").assertIsDisplayed()
            compose.onNodeWithText("Camera hole").performScrollTo().assertIsOn().performClick()
            val clean = compose.onNodeWithText("Clean status bar")
            clean.performScrollTo().assertIsOff().performClick().assertIsOn()
            compose.onNodeWithContentDescription("Undo").performClick()
            clean.assertIsOff()
            compose.onNodeWithContentDescription("Redo").performClick()
            clean.assertIsOn()
            val preview =
                compose
                    .onNodeWithTag("screenshot-canvas")
                    .assertIsDisplayed()
                    .fetchSemanticsNode()
                    .boundsInRoot
            assertEquals(432f / 832f, preview.width / preview.height, 0.01f)
            compose.onNodeWithTag("screenshot-done").performClick()
            val bitmap = renderScreenshot(app, checkNotNull(output), images)
            assertEquals(432 to 832, bitmap.width to bitmap.height)
            assertEquals(Color.rgb(20, 40, 200), bitmap[216, 32])
            assertEquals(Color.RED, bitmap[216, 416])
            assertNotEquals(Color.RED, bitmap[6, 416])
        }

    @Test
    fun importsCanHaveAFrameButNeverOfferCleaning() =
        showingFrame(capture.copy(insets = null, barColor = null)) {
            compose.onNodeWithText("Clean status bar").assertDoesNotExist()
            compose.onNodeWithText("Phone").performScrollTo().performClick().assertIsSelected()
            compose.onNodeWithText("Clean status bar").assertDoesNotExist()
            compose.onNodeWithTag("screenshot-done").performClick()
            val exported = checkNotNull(output)
            assertNull(exported.insets)
            assertEquals(Color.RED, renderScreenshot(app, exported, images)[160, 32])
        }

    @Test
    fun aCropBelowTheTopHasNoStatusBarOrCameraHole() =
        showingFrame(capture.cropping(ScreenshotRect(0.0, 64.0, 400.0, 700.0))) {
            compose.onNodeWithText("Phone").performScrollTo().performClick()
            compose.onNodeWithText("Camera hole").assertDoesNotExist()
            compose.onNodeWithText("Clean status bar").assertDoesNotExist()
            compose.onNodeWithTag("screenshot-done").performClick()
            val bitmap = renderScreenshot(app, checkNotNull(output), images)
            assertEquals(432 to 732, bitmap.width to bitmap.height)
            assertEquals(Color.RED, bitmap[216, 32])
        }
}
