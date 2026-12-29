package so.cap.mobile

import android.content.Intent
import androidx.activity.compose.setContent
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.width
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.semantics.getOrNull
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.assertHasClickAction
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsNotSelected
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isSelected
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.dp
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
import so.cap.kit.Studio
import so.cap.mobile.features.screenshot.ScreenshotEditorModel
import so.cap.mobile.features.screenshot.ScreenshotEditorScreen
import so.cap.mobile.features.screenshot.ScreenshotImages

@RunWith(AndroidJUnit4::class)
class ScreenshotEditorTest {
    @get:Rule(order = FreshAppState.OUTERMOST) val fresh = FreshAppState()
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
                moveTo(Offset(width * 0.9f, height * 0.9f))
                up()
            }

            val crop = checkNotNull(compose.runOnIdle { model.project.crop })
            assertEquals(800.0, crop.height, CROP_TOLERANCE)
            assertTrue("the crop is ${crop.width} wide", crop.width > 700.0)
        }
    }

    @Test
    fun twoRowsOfLabelledToolsLeaveTheWholeImageVisible() {
        val model = editorModel("root-tools")
        withEditor(model, widthDp = 412) {
            val canvas =
                compose.onNodeWithTag("screenshot-canvas").fetchSemanticsNode().boundsInRoot
            val tray =
                compose.onNodeWithTag("screenshot-tool-row").fetchSemanticsNode().boundsInRoot
            val done = compose.onNodeWithTag("screenshot-done").fetchSemanticsNode().boundsInRoot
            assertEquals(canvas.width, canvas.height, 1f)
            assertTrue(canvas.top >= done.bottom && canvas.bottom <= tray.top)
            val tiles = rootLabels.map { label ->
                val tile = compose.onNode(hasText(label)).assertIsDisplayed().assertHasClickAction()
                if (label == "Arrow") tile.assertIsSelected() else tile.assertIsNotSelected()
                val node = tile.fetchSemanticsNode()
                val bounds = node.boundsInRoot
                assertEquals(label, node.size.width.toFloat(), bounds.width, 1f)
                assertEquals(label, node.size.height.toFloat(), bounds.height, 1f)
                assertTrue(label, bounds.width >= minimumTap && bounds.height >= minimumTap)
                bounds
            }
            for (row in tiles.chunked(5)) {
                row.zipWithNext().forEach { (a, b) ->
                    assertEquals(a.top, b.top, 1f)
                    assertTrue(a.right <= b.left + 1f)
                }
            }
            assertTrue(tiles.first().bottom <= tiles[5].top + 1f)
            assertEquals(tiles.first().left, tiles[5].left, 1f)
            assertEquals(tiles[4].right, tiles.last().right, 1f)
            compose.onNodeWithTag("screenshot-tool-pixelate").performClick()
            compose.runOnIdle { assertEquals(ScreenshotEditorModel.Tool.PIXELATE, model.panel) }
        }
    }

    @Test
    fun everyToolIsReachableOnAShortNarrowScreenWithLargeText() {
        val model = editorModel("narrow-tools")
        withEditor(model, widthDp = 320, fontScale = 2f, maxHeightDp = 480) {
            for (label in rootLabels.take(7) + "More" + rootLabels.drop(7)) {
                if (label == "Highlight") compose.onNodeWithTag("screenshot-more").performClick()
                val node =
                    compose
                        .onNode(hasText(label))
                        .performScrollTo()
                        .assertIsDisplayed()
                        .assertHasClickAction()
                        .fetchSemanticsNode()
                assertTrue(
                    label,
                    node.boundsInRoot.width >= minimumTap && node.boundsInRoot.height >= minimumTap,
                )
                assertEquals(label, node.size.width.toFloat(), node.boundsInRoot.width, 1f)
                assertEquals(label, node.size.height.toFloat(), node.boundsInRoot.height, 1f)
            }
            compose.onNodeWithTag("screenshot-tool-style").performClick()
            compose.onNode(hasText("Wallpaper")).assertIsDisplayed()
            compose.onNodeWithTag("screenshot-done").assertIsDisplayed()
        }
    }

    private val minimumTap
        get() =
            48f *
                InstrumentationRegistry.getInstrumentation()
                    .targetContext
                    .resources
                    .displayMetrics
                    .density - 1f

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

            for (label in listOf("Wallpaper", "Gradient", "Colour", "None")) {
                backgroundChoice(label).assertExists()
            }
            compose.onNode(hasText("Padding")).assertExists()
            compose.onNode(hasText("Rounding")).assertExists()
            compose.onNode(hasText("Shadow")).assertExists()
            backgroundChoice("None").assertIsNotSelected().performClick().assertIsSelected()
            compose.runOnIdle {
                assertEquals(BackgroundSource.None, model.project.background.source)
            }
        }
    }

    @Test
    fun theStylePanelKeepsItsControlsVisibleAtTheLargestFont() {
        for (width in listOf(360, 412)) {
            val model =
                editorModel(
                    "style-large-$width",
                    background = Screenshots.DEFAULT_BACKGROUND.copy(rounding = 20.0),
                )
            withEditor(model, widthDp = width, fontScale = 2f) {
                compose.onNodeWithTag("screenshot-more").performScrollTo().performClick()
                compose.onNode(hasTestTag("screenshot-tool-style")).performScrollTo().performClick()

                val panel = compose.onNodeWithTag("screenshot-panel").fetchSemanticsNode()
                for (label in listOf("Wallpaper", "Gradient", "Colour", "None")) {
                    assertInsidePanel(
                        panel,
                        backgroundChoice(label).fetchSemanticsNode(),
                        label,
                    )
                }
                for ((label, value) in
                    listOf("Padding" to "10", "Rounding" to "20", "Shadow" to "60")) {
                    assertInsidePanel(
                        panel,
                        compose.onNode(hasText(label)).fetchSemanticsNode(),
                        label,
                    )
                    assertInsidePanel(
                        panel,
                        compose.onNode(sliderWithValue(value)).fetchSemanticsNode(),
                        "$label slider",
                    )
                }
            }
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

    @Test
    fun theColourSwatchesStayLargeEnoughToChooseOnANarrowPhone() {
        val model = editorModel("colour-size")
        withEditor(model, widthDp = 360) {
            compose.onNode(hasTestTag("screenshot-tool-style")).performScrollTo().performClick()
            compose.onNode(hasText("Colour")).performClick()
            val density =
                InstrumentationRegistry.getInstrumentation()
                    .targetContext
                    .resources
                    .displayMetrics
                    .density

            val first = compose.onNode(hasContentDescription("Colour 1")).fetchSemanticsNode()
            assertTrue("${first.size.width}", first.size.width >= 48f * density - 1f)
            compose.onNode(hasContentDescription("Colour 16")).performScrollTo().performClick()
            compose.runOnIdle {
                assertEquals(
                    BackgroundSource.Color(Studio.COLORS.last()),
                    model.project.background.source,
                )
            }
        }
    }

    private fun backgroundChoice(label: String) =
        compose
            .onNode(
                hasText(label) and
                    SemanticsMatcher.expectValue(SemanticsProperties.Role, Role.RadioButton)
            )
            .assertHasClickAction()

    private fun sliderWithValue(value: String) =
        SemanticsMatcher("slider with value $value") { node ->
            SemanticsProperties.ProgressBarRangeInfo in node.config &&
                node.config.getOrNull(SemanticsProperties.StateDescription) == value
        }

    private fun assertInsidePanel(
        panel: androidx.compose.ui.semantics.SemanticsNode,
        node: androidx.compose.ui.semantics.SemanticsNode,
        label: String,
    ) {
        val visible = node.boundsInRoot
        val edge = panel.boundsInRoot
        assertTrue(
            "$label is hard-clipped horizontally",
            abs(visible.width - node.size.width) <= 1f,
        )
        assertTrue("$label starts above the panel", visible.top >= edge.top - 1f)
        assertTrue("$label ends below the panel", visible.bottom <= edge.bottom + 1f)
        assertTrue("$label starts outside the panel", visible.left >= edge.left - 1f)
        assertTrue("$label ends outside the panel", visible.right <= edge.right + 1f)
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

    private fun withEditor(
        model: ScreenshotEditorModel,
        widthDp: Int? = null,
        fontScale: Float = 1f,
        maxHeightDp: Int? = null,
        test: () -> Unit,
    ) {
        val images = ScreenshotImages.of(createBitmap(1000, 1000))
        val intent =
            Intent(ApplicationProvider.getApplicationContext(), GalleryActivity::class.java)
        ActivityScenario.launch<GalleryActivity>(intent).use { scenario ->
            scenario.onActivity {
                it.setContent {
                    val density = LocalDensity.current
                    CompositionLocalProvider(
                        LocalDensity provides Density(density.density, fontScale = fontScale)
                    ) {
                        if (widthDp == null) {
                            ScreenshotEditorScreen(model, images, onClose = {}, onDone = {})
                        } else {
                            Box(
                                Modifier.width(widthDp.dp)
                                    .heightIn(
                                        max =
                                            maxHeightDp?.dp ?: androidx.compose.ui.unit.Dp.Infinity
                                    )
                                    .fillMaxHeight()
                            ) {
                                ScreenshotEditorScreen(model, images, onClose = {}, onDone = {})
                            }
                        }
                    }
                }
            }
            test()
        }
    }

    private companion object {
        const val CROP_TOLERANCE = 30.0
        val rootLabels =
            listOf(
                "Arrow",
                "Box",
                "Circle",
                "Text",
                "Draw",
                "Blur",
                "Pixelate",
                "Highlight",
                "Crop",
                "Style",
            )
    }
}
