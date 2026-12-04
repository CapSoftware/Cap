package so.cap.mobile

import android.content.Intent
import androidx.activity.compose.setContent
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isSelected
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.performTouchInput
import androidx.core.graphics.createBitmap
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import androidx.test.uiautomator.UiDevice
import kotlin.math.abs
import kotlin.math.roundToInt
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import so.cap.kit.Annotation
import so.cap.kit.AnnotationPoint
import so.cap.kit.AnnotationType
import so.cap.kit.BackgroundConfiguration
import so.cap.kit.BackgroundSource
import so.cap.kit.Rgb
import so.cap.kit.ScreenshotProject
import so.cap.kit.Screenshots
import so.cap.mobile.features.screenshot.ScreenshotEditorModel
import so.cap.mobile.features.screenshot.ScreenshotEditorScreen
import so.cap.mobile.features.screenshot.ScreenshotImages

@RunWith(AndroidJUnit4::class)
class ScreenshotEditorTest {
    @get:Rule val compose = createEmptyComposeRule()

    @Test
    fun aCropFollowsTheFingerUntilItLifts() {
        val model =
            ScreenshotEditorModel(
                ScreenshotProject(
                    "crop",
                    1000,
                    1000,
                    background =
                        BackgroundConfiguration(
                            source = BackgroundSource.Color(Rgb(0x00, 0x00, 0x00)),
                            padding = 0.0,
                            rounding = 0.0,
                            shadow = 0.0,
                        ),
                ),
                {},
                { 0.0 to 0.0 },
            )
        model.choose(ScreenshotEditorModel.Tool.CROP)
        val images = ScreenshotImages.of(createBitmap(1000, 1000))
        val intent =
            Intent(ApplicationProvider.getApplicationContext(), GalleryActivity::class.java)
        ActivityScenario.launch<GalleryActivity>(intent).use { scenario ->
            scenario.onActivity {
                it.setContent { ScreenshotEditorScreen(model, images, onClose = {}, onDone = {}) }
            }
            val canvas = compose.onNode(hasTestTag("screenshot-canvas"))

            canvas.performTouchInput {
                down(Offset(width * 0.1f, height * 0.1f))
                moveTo(Offset(width * 0.15f, height * 0.1f))
                moveTo(Offset(width * 0.5f, height * 0.3f))
            }
            canvas.performTouchInput {
                moveTo(Offset(width * 0.9f, height * 0.9f))
                up()
            }

            val crop = checkNotNull(compose.runOnIdle { model.project.crop })
            assertEquals(800.0, crop.height, CROP_TOLERANCE)
            assertTrue("the crop is ${crop.width} wide", crop.width > 700.0)
        }
    }

    @Test
    fun theRootToolsAreVisibleTextAndPixelateStaysLast() {
        val model = editorModel("root-tools")
        withEditor(model) {
            compose.onNode(hasText("Arrow")).assertExists()
            compose.onNode(hasText("Box")).assertExists()
            compose.onNode(hasText("Circle")).assertExists()
            compose.onNode(hasText("Text")).assertExists()
            compose.onNode(hasText("Draw")).assertExists()
            compose.onNode(hasText("Blur")).assertExists()
            compose.onNode(hasText("Highlight")).assertExists()
            compose.onNode(hasText("Crop")).assertExists()
            compose.onNode(hasText("Style")).assertExists()
            compose.onNode(hasText("Pixelate")).assertExists()

            val style = compose.onNode(hasTestTag("screenshot-tool-style")).fetchSemanticsNode()
            val pixelate =
                compose.onNode(hasTestTag("screenshot-tool-pixelate")).fetchSemanticsNode()
            assertTrue(pixelate.positionInRoot.x > style.positionInRoot.x)
        }
    }

    @Test
    fun theArrowPanelShowsColourWidthAndDeleteControls() {
        val model = editorModel("arrow-panel", arrow = true)
        withEditor(model) {
            compose.onNode(hasTestTag("screenshot-tool-arrow")).performClick()
            compose.onNode(hasText("Width")).assertExists()
            compose.onNode(hasContentDescription("Blue")).assertExists()
            compose.runOnIdle { model.tap(AnnotationPoint(0.4, 0.35), 1.0) }
            compose.onNode(hasText("Delete this arrow")).performScrollTo().assertExists()
        }
    }

    @Test
    fun theStylePanelShowsTheFourSourcesAndThreeTickSliders() {
        val model = editorModel("style-panel")
        withEditor(model) {
            compose.onNode(hasTestTag("screenshot-tool-style")).performScrollTo().performClick()

            compose.onNode(hasText("Wallpaper")).assertExists()
            compose.onNode(hasText("Gradient")).assertExists()
            compose.onNode(hasText("Colour")).assertExists()
            compose.onNode(hasText("None")).assertExists()
            compose.onNode(hasText("Padding")).assertExists()
            compose.onNode(hasText("Rounding")).assertExists()
            compose.onNode(hasText("Shadow")).assertExists()
        }
    }

    @Test
    fun theArrowPanelFitsEveryColourOnADesignWidthPhone() {
        val model = editorModel("arrow-fit", arrow = true)
        withEditor(model) {
            compose.onNode(hasTestTag("screenshot-tool-arrow")).performClick()

            assertSwatchesFit(
                listOf("Blue", "Sky blue", "Yellow", "Orange", "Green", "White", "Black")
            )
        }
    }

    @Test
    fun draggingOnTheCanvasCommitsAnArrow() {
        val model = editorModel("arrow-drag")
        withEditor(model) {
            compose.onNode(hasTestTag("screenshot-tool-arrow")).performClick()
            swipeCanvas(0.4f, 0.45f, 0.6f, 0.6f)

            compose.runOnIdle {
                val arrow = model.project.annotations.single()
                assertEquals(AnnotationType.ARROW, arrow.type)
                assertTrue(arrow.width > 0.0)
                assertTrue(arrow.height > 0.0)
            }
        }
    }

    @Test
    fun theWallpaperSwatchesFitAndKeepSelectionSemantics() {
        val model = editorModel("wallpaper-fit", background = Screenshots.DEFAULT_BACKGROUND)
        withEditor(model) {
            compose.onNode(hasTestTag("screenshot-tool-style")).performScrollTo().performClick()

            assertSwatchesFit(listOf("Sky", "Dusk", "Paper", "Ink", "Mint", "Sand"))
            compose.onNode(hasContentDescription("Sky") and isSelected()).assertIsSelected()
            compose.onNode(hasContentDescription("Sand")).performClick()
            compose.runOnIdle {
                assertEquals(
                    BackgroundSource.Wallpaper("design/sand"),
                    model.project.background.source,
                )
            }
        }
    }

    private fun swipeCanvas(
        startX: Float,
        startY: Float,
        endX: Float,
        endY: Float,
    ) {
        val bounds =
            compose.onNode(hasTestTag("screenshot-canvas")).fetchSemanticsNode().boundsInRoot
        val device = UiDevice.getInstance(InstrumentationRegistry.getInstrumentation())
        device.swipe(
            (bounds.left + bounds.width * startX).roundToInt(),
            (bounds.top + bounds.height * startY).roundToInt(),
            (bounds.left + bounds.width * endX).roundToInt(),
            (bounds.top + bounds.height * endY).roundToInt(),
            20,
        )
        compose.waitForIdle()
    }

    private fun assertSwatchesFit(labels: List<String>) {
        val editor =
            compose.onNode(hasTestTag("screenshot-editor")).fetchSemanticsNode().boundsInRoot
        val density =
            InstrumentationRegistry.getInstrumentation()
                .targetContext
                .resources
                .displayMetrics
                .density
        val inset = 24f * density
        for (label in labels) {
            val node = compose.onNode(hasContentDescription(label)).fetchSemanticsNode()
            val bounds = node.boundsInRoot
            assertTrue("$label starts outside the panel", bounds.left >= editor.left + inset - 1f)
            assertTrue("$label ends outside the panel", bounds.right <= editor.right - inset + 1f)
            assertTrue("$label is hard-clipped", abs(bounds.width - node.size.width) <= 1f)
        }
    }

    private fun editorModel(
        id: String,
        arrow: Boolean = false,
        background: BackgroundConfiguration =
            BackgroundConfiguration(
                source = BackgroundSource.Color(Rgb(0x00, 0x00, 0x00)),
                padding = 0.0,
                rounding = 0.0,
                shadow = 0.0,
            ),
    ): ScreenshotEditorModel =
        ScreenshotEditorModel(
            ScreenshotProject(
                id,
                1000,
                1000,
                background = background,
                annotations =
                    if (arrow) {
                        listOf(
                            Annotation(
                                "selected-arrow",
                                AnnotationType.ARROW,
                                0.2,
                                0.2,
                                0.4,
                                0.3,
                            )
                        )
                    } else {
                        emptyList()
                    },
            ),
            {},
            { 0.0 to 0.0 },
        )

    private fun withEditor(model: ScreenshotEditorModel, test: () -> Unit) {
        val images = ScreenshotImages.of(createBitmap(1000, 1000))
        val intent =
            Intent(ApplicationProvider.getApplicationContext(), GalleryActivity::class.java)
        ActivityScenario.launch<GalleryActivity>(intent).use { scenario ->
            scenario.onActivity {
                it.setContent { ScreenshotEditorScreen(model, images, onClose = {}, onDone = {}) }
            }
            test()
        }
    }

    private companion object {
        const val CROP_TOLERANCE = 30.0
    }
}
