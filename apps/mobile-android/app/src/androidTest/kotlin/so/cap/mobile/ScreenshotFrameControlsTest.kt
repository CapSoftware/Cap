package so.cap.mobile

import android.content.Intent
import android.graphics.Color
import androidx.activity.compose.setContent
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.assertIsOff
import androidx.compose.ui.test.assertIsOn
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.captureToImage
import androidx.compose.ui.test.hasAnyAncestor
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.test.swipe
import androidx.core.graphics.createBitmap
import androidx.core.graphics.get
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import androidx.test.espresso.Espresso
import androidx.test.ext.junit.runners.AndroidJUnit4
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import so.cap.kit.BackgroundConfiguration
import so.cap.kit.BackgroundSource
import so.cap.kit.Rgb
import so.cap.kit.ScreenInsets
import so.cap.kit.ScreenshotProject
import so.cap.kit.ScreenshotRect
import so.cap.kit.Studio
import so.cap.mobile.features.screenshot.ScreenshotEditorModel
import so.cap.mobile.features.screenshot.ScreenshotEditorScreen
import so.cap.mobile.features.screenshot.ScreenshotImages
import so.cap.mobile.features.screenshot.ScreenshotOutput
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
    private val uncertain =
        capture.copy(insets = checkNotNull(capture.insets).copy(statusBarMayBeAbsent = true))

    private fun showingFrame(project: ScreenshotProject, test: (ScreenshotEditorModel) -> Unit) {
        val model =
            ScreenshotEditorModel(
                project,
                images.map,
                onChange = {},
                measureText = { _, _ -> 0.0 to 0.0 },
            )
        ActivityScenario.launch<GalleryActivity>(Intent(app, GalleryActivity::class.java)).use {
            scenario ->
            scenario.onActivity {
                it.setContent {
                    ScreenshotEditorScreen(
                        model,
                        images,
                        onClose = {},
                        output = ScreenshotOutput({}, {}, {}, {}),
                    )
                }
            }
            compose.onNodeWithTag("screenshot-tool-frame").performScrollTo().performClick()
            test(model)
        }
    }

    private fun setting(name: String) =
        compose.onNode(hasText(name) and hasAnyAncestor(hasTestTag("screenshot-settings")))

    private fun barPixel(): Int {
        val image = compose.onNodeWithTag("screenshot-canvas").captureToImage().asAndroidBitmap()
        return image[image.width / 2, image.height / 50]
    }

    @Test
    fun aLookFramesThePictureInOneTapAndUndoTakesItAway() =
        showingFrame(capture) { model ->
            compose.onNodeWithTag("screenshot-look-plain").assertIsSelected()
            compose.onNodeWithTag("screenshot-look-ink").performScrollTo().performClick()
            compose.onNodeWithTag("screenshot-look-ink").assertIsSelected()

            compose.runOnIdle {
                assertEquals(Studio.INK_WALLPAPER, model.project.background.source)
                assertTrue(model.project.background.padding > 0.0)
            }
            compose.onNodeWithTag("screenshot-undo").performClick()
            compose.onNodeWithTag("screenshot-look-plain").assertIsSelected()
        }

    @Test
    fun aShadowKeepsItsPlaceAndWaitsForABackground() =
        showingFrame(capture) { model ->
            val before = settings()
            setting("Edges").performClick()
            compose.onNodeWithContentDescription("Shadow").assertIsNotEnabled()
            setting("Looks").performClick()
            compose.onNodeWithTag("screenshot-look-ink").performScrollTo().performClick()
            assertEquals(before, settings())
            setting("Edges").performClick()
            compose.onNodeWithContentDescription("Shadow").assertIsEnabled().performTouchInput {
                swipe(centerLeft, centerRight, 200)
            }

            compose.runOnIdle { assertEquals(100.0, model.project.background.shadow, 0.0) }
        }

    private fun settings(): List<Rect> =
        listOf("Looks", "Background", "Size", "Edges", "Device").map {
            setting(it).assertIsDisplayed().fetchSemanticsNode().boundsInRoot
        }

    @Test
    fun aBackgroundChosenForABarePictureLeavesRoomToSeeIt() =
        showingFrame(capture) { model ->
            setting("Background").performClick()
            compose.onNodeWithContentDescription("Background 3 of", substring = true).performClick()

            compose.runOnIdle {
                assertNotEquals(BackgroundSource.None, model.project.background.source)
                assertTrue(model.project.background.padding > 0.0)
            }
            Espresso.pressBack()
            compose.onNodeWithTag("screenshot-look-plain").assertIsDisplayed()
        }

    @Test
    fun anUncertainBarPreviewsWithoutEditingUntilKept() =
        showingFrame(uncertain) { model ->
            setting("Device").performClick()
            val clean = compose.onNodeWithTag("screenshot-status-bar")
            val apply = compose.onNodeWithTag("apply-status-bar")
            apply.assertDoesNotExist()
            val original = barPixel()
            assertEquals(Color.RED, original)
            clean.assertIsOff().performClick()
            apply.assertIsDisplayed()
            val preview = barPixel()
            assertTrue(Color.blue(preview) > Color.red(preview))
            compose.runOnIdle { assertFalse(model.canUndo) }
            compose.onNodeWithText("Cancel").performClick()
            apply.assertDoesNotExist()
            clean.assertIsOff()
            assertEquals(original, barPixel())
            clean.performClick()
            apply.assertExists()
            Espresso.pressBack()
            apply.assertDoesNotExist()
            clean.assertIsOff()
            assertEquals(original, barPixel())
            compose.runOnIdle { assertFalse(model.canUndo) }
            clean.performClick()
            apply.performClick()
            clean.assertIsOn()
            assertEquals(Color.rgb(20, 40, 200), barPixel())
            compose.onNodeWithContentDescription("Undo frame").performClick()
            clean.assertIsOff()
            compose.runOnIdle { assertFalse(model.canUndo) }
            compose.onNodeWithContentDescription("Redo frame").performClick()
            clean.assertIsOn()
            apply.assertDoesNotExist()
        }

    @Test
    fun aSavedCleanBarOpensAndTurnsOffWithoutConfirmation() {
        val background = uncertain.background
        val enabled = background.copy(device = background.device.copy(cleanStatusBar = true))
        showingFrame(uncertain.copy(background = enabled)) {
            setting("Device").performClick()
            val clean = compose.onNodeWithTag("screenshot-status-bar")
            clean.assertIsOn().performClick().assertIsOff()
            compose.onNodeWithTag("apply-status-bar").assertDoesNotExist()
        }
    }

    @Test
    fun thePhoneAndCleanBarReachThePreviewAndTheFile() =
        showingFrame(capture) { model ->
            setting("Device").performClick()
            compose.onNodeWithTag("screenshot-frame-0").assertIsSelected()
            compose.onNodeWithTag("screenshot-frame-2").performClick().assertIsSelected()
            compose.onNodeWithTag("screenshot-hole").assertIsOn().performClick().assertIsOff()
            compose.onNodeWithTag("screenshot-status-bar").performClick().assertIsOn()

            val preview =
                compose
                    .onNodeWithTag("screenshot-canvas")
                    .assertIsDisplayed()
                    .fetchSemanticsNode()
                    .boundsInRoot
            assertEquals(432f / 832f, preview.width / preview.height, 0.01f)
            val project = compose.runOnIdle { model.project }
            val bitmap = renderScreenshot(app, project, images)
            assertEquals(432 to 832, bitmap.width to bitmap.height)
            assertEquals(Color.rgb(20, 40, 200), bitmap[216, 32])
            assertEquals(Color.RED, bitmap[216, 416])
            assertNotEquals(Color.RED, bitmap[6, 416])
        }

    @Test
    fun importsCanHaveAPhoneButNeverOfferACleanBar() =
        showingFrame(capture.copy(insets = null, barColor = null)) { model ->
            setting("Device").performClick()
            compose.onNodeWithTag("screenshot-frame-1").performClick().assertIsSelected()
            compose.onNodeWithTag("screenshot-hole").assertIsDisplayed()
            compose.onNodeWithTag("screenshot-status-bar").assertDoesNotExist()
            val exported = compose.runOnIdle { model.project }
            assertNull(exported.insets)
            assertEquals(Color.RED, renderScreenshot(app, exported, images)[160, 32])
        }

    @Test
    fun aCropBelowTheTopHasNoStatusBarOrCameraHole() =
        showingFrame(capture.cropping(ScreenshotRect(0.0, 64.0, 400.0, 700.0))) { model ->
            setting("Device").performClick()
            compose.onNodeWithTag("screenshot-frame-1").performClick()
            compose.onNodeWithTag("screenshot-status-bar").assertDoesNotExist()
            compose.onNodeWithTag("screenshot-hole").assertDoesNotExist()
            val project = compose.runOnIdle { model.project }
            val bitmap = renderScreenshot(app, project, images)
            assertEquals(432 to 732, bitmap.width to bitmap.height)
            assertEquals(Color.RED, bitmap[216, 32])
        }
}
