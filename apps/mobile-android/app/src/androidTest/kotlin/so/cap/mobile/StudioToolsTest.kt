package so.cap.mobile

import android.content.Intent
import androidx.activity.compose.setContent
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.heightIn
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.test.assertHasClickAction
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.dp
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import so.cap.kit.ZoomSegment
import so.cap.mobile.features.studio.StudioEditorModel

@RunWith(AndroidJUnit4::class)
class StudioToolsTest {
    @get:Rule(order = FreshAppState.OUTERMOST) val fresh = FreshAppState()
    @get:Rule val compose = createEmptyComposeRule()

    private lateinit var model: StudioEditorModel
    private val tools =
        listOf(
            "Clips",
            "Auto-zoom",
            "Camera",
            "Captions",
            "Background",
            "Frame",
            "Reframe",
            "Clean up",
        )

    private fun editing(width: Int = 412, height: Int = 915, scale: Float = 1f, test: () -> Unit) {
        val intent =
            Intent(ApplicationProvider.getApplicationContext(), GalleryActivity::class.java)
        ActivityScenario.launch<GalleryActivity>(intent).use { scenario ->
            scenario.onActivity {
                it.setContent {
                    BoxWithConstraints {
                        val density = Density(constraints.maxWidth.toFloat() / width, scale)
                        CompositionLocalProvider(LocalDensity provides density) {
                            Box(Modifier.heightIn(max = height.dp)) {
                                StudioEditorSample(
                                    tool = null,
                                    prepare = {
                                        model = it
                                        it.seek(8.0)
                                    },
                                )
                            }
                        }
                    }
                }
            }
            test()
        }
    }

    @Test
    fun thePreviewTimelineAndBothRowsFitWithoutScrolling() = editing {
        val output = compose.onNodeWithTag("studio-output").fetchSemanticsNode().boundsInRoot
        val timeline = compose.onNodeWithTag("studio-timeline").fetchSemanticsNode().boundsInRoot
        val export =
            compose
                .onNodeWithTag("studio-export")
                .assertIsEnabled()
                .fetchSemanticsNode()
                .boundsInRoot
        assertEquals(9f / 16f, output.width / output.height, 0.005f)
        assertTrue(export.bottom <= output.top && output.bottom <= timeline.top)
        val width = compose.onNodeWithTag("studio-editor").fetchSemanticsNode().boundsInRoot.width
        val minimum = 48f * width / 412f - 1f
        assertTrue(export.height >= minimum && export.width >= minimum)
        val tiles = tools.map { label ->
            val node =
                compose
                    .onNode(hasText(label))
                    .assertIsDisplayed()
                    .assertHasClickAction()
                    .fetchSemanticsNode()
            val bounds = node.boundsInRoot
            assertTrue(label, bounds.top >= timeline.bottom - 1f)
            assertTrue(label, bounds.width >= minimum && bounds.height >= minimum)
            assertEquals(label, node.size.width.toFloat(), bounds.width, 1f)
            assertEquals(label, node.size.height.toFloat(), bounds.height, 1f)
            bounds
        }
        for (row in tiles.chunked(4)) {
            row.zipWithNext().forEach { (a, b) ->
                assertEquals(a.top, b.top, 1f)
                assertTrue(a.right <= b.left + 1f)
            }
        }
        assertTrue(tiles.first().bottom <= tiles[4].top + 1f)
        assertEquals(tiles.first().left, tiles[4].left, 1f)
        assertEquals(tiles[3].right, tiles.last().right, 1f)
        compose.onNodeWithTag("studio-tool-cleanup").performClick()
        compose.runOnIdle { assertEquals(StudioEditorModel.Tool.CLEANUP, model.tool) }
        compose.onNodeWithTag("studio-export").performClick()
        compose.onNodeWithTag("export-start").assertIsDisplayed()
    }

    @Test
    fun theRulerSeeksAndOnlyADragOnTheSelectedClipTrimsIt() = editing {
        compose.onNodeWithTag("studio-tool-clips").performClick()
        compose.onNode(hasText("Split at 0:08")).assertIsEnabled()
        compose.onNodeWithTag("studio-timeline").performTouchInput {
            down(Offset(width * 0.42f, height * 0.1f))
            moveTo(Offset(width * 0.25f, height * 0.1f))
            up()
        }
        compose.runOnIdle {
            assertEquals(10.5, model.outputTime, 0.1)
            assertEquals(18.0, model.timeline.clips.first().end, 0.01)
        }
        compose.onNodeWithTag("studio-timeline").performTouchInput {
            down(Offset(width * 0.42f, height * 0.6f))
            moveTo(Offset(width * 0.32f, height * 0.6f))
            up()
        }
        compose.runOnIdle {
            assertEquals(13.8, model.timeline.clips.first().end, 0.1)
            assertEquals(18.0, model.timeline.clips[1].start, 0.01)
            assertTrue(!model.isTrimming && !model.isScrubbing)
        }
        compose.onNodeWithTag("studio-clip-done").performClick()
        compose.onNodeWithTag("studio-tool-clips").assertIsDisplayed()
    }

    @Test
    fun atDoubleTextSizeEveryCompactToolFitsBeforeScrolling() =
        editing(320, 568, 2f) {
            compose.runOnIdle {
                model.change(
                    model.project.copy(
                        zoomsSuggested = true,
                        zoomSegments = listOf(ZoomSegment(1.0, 2.5, suggested = true)),
                    )
                )
            }
            val width =
                compose.onNodeWithTag("studio-editor").fetchSemanticsNode().boundsInRoot.width
            val minimum = 48f * width / 320f - 1f
            val output = compose.onNodeWithTag("studio-output").fetchSemanticsNode().boundsInRoot
            assertTrue(output.height >= 88f * width / 320f - 1f)
            for (label in listOf("Clips", "Auto-zoom", "Camera", "Captions", "Frame", "More")) {
                val node =
                    compose
                        .onNode(hasText(label))
                        .assertIsDisplayed()
                        .assertHasClickAction()
                        .fetchSemanticsNode()
                val bounds = node.boundsInRoot
                assertTrue(label, bounds.width >= minimum && bounds.height >= minimum)
                assertEquals(label, node.size.width.toFloat(), bounds.width, 1f)
                assertEquals(label, node.size.height.toFloat(), bounds.height, 1f)
            }
        }

    @Test
    fun atDoubleTextSizeTheLastToolAndExportRemainReachable() =
        editing(320, 480, 2f) {
            compose.onNodeWithTag("studio-tool-zoom").assertIsDisplayed()
            for (label in listOf("Clips", "Auto-zoom", "Camera", "Captions", "Frame", "More")) {
                compose
                    .onNode(hasText(label))
                    .performScrollTo()
                    .assertIsDisplayed()
                    .assertHasClickAction()
            }
            compose.onNodeWithTag("studio-more").performClick()
            for (label in listOf("Background", "Reframe", "Clean up")) {
                compose
                    .onNode(hasText(label))
                    .performScrollTo()
                    .assertIsDisplayed()
                    .assertHasClickAction()
            }
            compose.onNodeWithTag("studio-tool-cleanup").performClick()
            compose.runOnIdle { assertEquals(StudioEditorModel.Tool.CLEANUP, model.tool) }
            compose.onNodeWithTag("studio-export").assertIsDisplayed().assertIsEnabled()
        }
}
