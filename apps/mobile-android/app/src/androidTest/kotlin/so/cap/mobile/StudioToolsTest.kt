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
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.assertContentDescriptionContains
import androidx.compose.ui.test.assertHasClickAction
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.click
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onLast
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.test.pinch
import androidx.compose.ui.test.swipe
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.dp
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import so.cap.kit.ZoomSegment
import so.cap.mobile.features.studio.StudioEditorModel
import so.cap.mobile.features.studio.TimelineSelection

@RunWith(AndroidJUnit4::class)
class StudioToolsTest {
    @get:Rule(order = FreshAppState.OUTERMOST) val fresh = FreshAppState()
    @get:Rule val compose = createEmptyComposeRule()

    private lateinit var model: StudioEditorModel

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
                                    captionsTray = { _, room -> Box(room) },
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

    private fun bounds(tag: String) = compose.onNodeWithTag(tag).fetchSemanticsNode().boundsInRoot

    @Test
    fun theVideoLeadsAndOneRowOfToolsScrollsUnderTheTimeline() = editing {
        val screen = bounds("studio-editor")
        val output = bounds("studio-output")
        val timeline = bounds("studio-timeline")
        val export = bounds("studio-export")
        assertEquals(9f / 16f, output.width / output.height, 0.005f)
        assertTrue(output.height >= screen.height * 0.5f)
        assertTrue(export.bottom <= output.top && output.bottom <= timeline.top)
        val minimum = 48f * screen.width / 412f - 1f
        assertTrue(export.height >= minimum && export.width >= minimum)
        var top: Float? = null
        for (tool in listOf("background", "zoom", "words", "captions", "camera", "shape")) {
            val node =
                compose
                    .onNodeWithTag("studio-tool-$tool")
                    .performScrollTo()
                    .assertIsDisplayed()
                    .assertHasClickAction()
                    .fetchSemanticsNode()
            assertTrue(tool, node.size.width >= minimum && node.size.height >= minimum)
            assertTrue(tool, node.boundsInRoot.top >= timeline.bottom - 1f)
            assertEquals(tool, top ?: node.boundsInRoot.top, node.boundsInRoot.top, 1f)
            top = node.boundsInRoot.top
        }
    }

    @Test
    fun noToolTakesTheVideoBelowHalfTheScreen() = editing {
        val half = bounds("studio-editor").height * 0.5f - 1f
        val resting = bounds("studio-output")
        for (tool in listOf("background", "shape", "captions")) {
            compose.onNodeWithTag("studio-tool-$tool").performScrollTo().performClick()
            compose.waitForIdle()
            val stage = bounds("studio-preview")
            assertTrue("$tool: ${stage.height} of $half", stage.height >= half)
            if (tool == "background" || tool == "shape") {
                assertEquals(tool, resting.height, bounds("studio-output").height, 1f)
                compose.onNodeWithTag("studio-back").performClick()
            } else compose.runOnIdle { model.closePanel() }
            compose.runOnIdle { assertNull(model.tool) }
        }
        compose.onNodeWithTag("studio-export").performClick()
        compose.onNodeWithTag("export-link").assertExists()
        compose.waitForIdle()
        assertTrue(bounds("studio-preview").height >= half)
    }

    @Test
    fun onATabletThePaneIsNeverLeftEmptyAndTheTimelineRunsUnderIt() =
        editing(1280, 900) {
            val timeline = bounds("studio-timeline")
            assertEquals(bounds("studio-editor").width, timeline.width, 1f)
            assertEquals(timeline.center.x, bounds("studio-play").center.x, 1f)
            assertTrue(bounds("studio-tool-row").bottom <= timeline.top)

            compose.runOnIdle {
                model.addZoom()
                model.select(TimelineSelection.Nothing)
            }
            compose.onNodeWithTag("studio-tool-zoom").performClick()
            compose.onAllNodesWithTag("studio-zoom-card").onLast().performClick()
            val last = compose.runOnIdle { model.project.zoomSegments.lastIndex }
            compose.runOnIdle { assertEquals(last, model.selectedZoom) }
            compose.onAllNodesWithTag("studio-zoom-card").onLast().assertIsSelected()
            compose.onNodeWithTag("studio-zoom-amount").assertIsDisplayed()

            compose.runOnIdle { model.select(TimelineSelection.Clip(0)) }
            compose.onNodeWithTag("studio-split").assertIsDisplayed()
            compose.onNodeWithTag("studio-look-sky").assertIsDisplayed()

            compose.runOnIdle { model.choose(StudioEditorModel.Tool.CAPTIONS) }
            compose.waitForIdle()
            val large = 240f * timeline.width / 1280f
            assertTrue(bounds("studio-panel").height >= large)
            compose.runOnIdle { model.closePanel() }
            compose.onNodeWithTag("studio-tool-shape").assertIsDisplayed()
        }

    @Test
    fun aScreenReaderHearsWholeSecondsWhileTheVideoPlays() = editing {
        compose.runOnIdle { model.seek(8.4) }
        compose
            .onNodeWithTag("studio-time")
            .assertContentDescriptionContains("0:08.40", substring = true)
        compose.runOnIdle { model.togglePlay() }
        val spoken =
            compose
                .onNodeWithTag("studio-time")
                .fetchSemanticsNode()
                .config[SemanticsProperties.ContentDescription]
                .single()
        assertTrue(spoken, "0:08" in spoken && "0:08." !in spoken)
        compose.runOnIdle { model.pause() }
    }

    @Test
    fun aTallTrayMakesItsRoomByItselfAndGivesItBack() = editing {
        val resting = bounds("studio-preview")
        compose.onNodeWithTag("studio-tool-words").performScrollTo().performClick()
        compose.waitForIdle()
        assertTrue(bounds("studio-preview").height < resting.height * 0.9f)
        compose.runOnIdle { model.closePanel() }
        compose.waitForIdle()
        assertEquals(resting.height, bounds("studio-preview").height, 1f)
    }

    @Test
    fun tappingAClipSwapsTheRowForItsOwnActions() = editing {
        compose.runOnIdle { model.select(TimelineSelection.Clip(0)) }
        compose.onNodeWithTag("studio-tool-background").assertDoesNotExist()
        compose.onNodeWithTag("studio-split").assertIsEnabled()
        compose.onNodeWithTag("studio-timeline").performTouchInput {
            down(Offset(width * 0.42f, height * 0.1f))
            moveTo(Offset(width * 0.25f, height * 0.1f))
            up()
        }
        compose.runOnIdle { assertEquals(18.0, model.timeline.clips.first().end, 0.01) }
        compose.onNodeWithTag("studio-back").performClick()
        compose.runOnIdle { assertEquals(TimelineSelection.Nothing, model.selection) }
        compose.onNodeWithTag("studio-tool-background").assertIsDisplayed()
    }

    @Test
    fun theCameraIsDraggedOnThePictureAndPinchedInOneUndoStepEach() = editing {
        val before = compose.runOnIdle { model.project }
        val camera = bounds("studio-camera")
        val touch = bounds("studio-touch")
        val grab = camera.center - touch.topLeft
        compose.onNodeWithTag("studio-touch").performTouchInput {
            down(grab)
            repeat(10) { moveBy(Offset(-camera.width / 10, -camera.height / 5)) }
            up()
        }
        val moved = bounds("studio-camera")
        assertTrue("$camera $moved", moved.top < camera.top - camera.height)
        compose.runOnIdle { assertNotNull(model.project.camera.place) }

        val centre = moved.center - touch.topLeft
        compose.onNodeWithTag("studio-touch").performTouchInput {
            pinch(
                centre - Offset(20f, 0f),
                centre - Offset(60f, 0f),
                centre + Offset(20f, 0f),
                centre + Offset(60f, 0f),
            )
        }
        compose.runOnIdle {
            assertTrue(model.project.camera.size > before.camera.size)
            model.undo()
            assertEquals(before.camera.size, model.project.camera.size, 0.0)
            model.undo()
            assertEquals(before, model.project)
            assertFalse(model.canUndo)
        }
    }

    @Test
    fun aSwipeThatMissesTheCameraDoesNotPlay() = editing {
        val picture = compose.onNodeWithTag("studio-touch")
        picture.performTouchInput { swipe(Offset(width * 0.3f, height * 0.3f), center) }
        compose.runOnIdle { assertFalse(model.isPlaying) }
        picture.performTouchInput { click(Offset(width * 0.3f, height * 0.3f)) }
        compose.runOnIdle { assertTrue(model.isPlaying) }
    }

    @Test
    fun aTapPlaysAndASelectedZoomIsAimedByDragging() = editing {
        compose.runOnIdle {
            model.change(model.project.copy(zoomSegments = listOf(ZoomSegment(2.0, 6.0))))
            model.select(TimelineSelection.Zoom(0))
        }
        compose.onNodeWithTag("studio-zoom-amount").assertExists()
        compose.onNodeWithTag("studio-touch").performTouchInput {
            down(center)
            repeat(8) { moveBy(Offset(-width / 40f, -height / 40f)) }
            up()
        }
        compose.runOnIdle {
            val zoom = model.project.zoomSegments.single()
            assertTrue("$zoom", zoom.x < 0.45 && zoom.y < 0.45)
            model.select(TimelineSelection.Nothing)
        }
        compose.onNodeWithTag("studio-touch").performTouchInput { click(center) }
        compose.runOnIdle { assertTrue(model.isPlaying) }
    }

    @Test
    fun atDoubleTextSizeOnASmallPhoneEveryToolAndExportCanBeReached() =
        editing(320, 568, 2f) {
            val screen = bounds("studio-editor")
            val minimum = 48f * screen.width / 320f - 1f
            for (tool in listOf("background", "zoom", "words", "captions", "camera", "shape")) {
                val node =
                    compose
                        .onNodeWithTag("studio-tool-$tool")
                        .performScrollTo()
                        .assertIsDisplayed()
                        .assertHasClickAction()
                        .fetchSemanticsNode()
                assertTrue(tool, node.size.width >= minimum && node.size.height >= minimum)
            }
            compose.onNodeWithTag("studio-tool-words").performScrollTo().performClick()
            compose.runOnIdle { assertEquals(StudioEditorModel.Tool.WORDS, model.tool) }
            compose.onNodeWithTag("studio-export").assertIsDisplayed().assertIsEnabled()
        }
}
