package so.cap.mobile.features.studio

import android.content.Intent
import androidx.activity.compose.setContent
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.heightIn
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.semantics.getOrNull
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.click
import androidx.compose.ui.test.doubleClick
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performSemanticsAction
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.test.pinch
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import so.cap.kit.EditTimeline
import so.cap.kit.ZoomSegment
import so.cap.mobile.FreshAppState
import so.cap.mobile.GalleryActivity
import so.cap.mobile.StudioEditorSample

@RunWith(AndroidJUnit4::class)
class StudioTimelineTest {
    @get:Rule(order = FreshAppState.OUTERMOST) val fresh = FreshAppState()
    @get:Rule val compose = createEmptyComposeRule()

    private lateinit var model: StudioEditorModel
    private var room by mutableStateOf(Dp.Infinity)

    private fun editing(test: () -> Unit) {
        val intent =
            Intent(ApplicationProvider.getApplicationContext(), GalleryActivity::class.java)
        ActivityScenario.launch<GalleryActivity>(intent).use { scenario ->
            scenario.onActivity {
                it.setContent {
                    Box(Modifier.heightIn(max = room)) {
                        StudioEditorSample(
                            tool = null,
                            prepare = { made ->
                                model = made
                                made.change(
                                    made.project
                                        .editing(EditTimeline(made.timeline.sourceDuration))
                                        .copy(zoomSegments = listOf(ZoomSegment(9.0, 11.0)))
                                )
                                made.splitAt(8.0)
                                made.clearSelection()
                                made.seek(8.0)
                            },
                        )
                    }
                }
            }
            test()
        }
    }

    private fun timeline() = compose.onNodeWithTag("studio-timeline")

    private fun bounds(label: String): Rect {
        val root = timeline().fetchSemanticsNode().boundsInRoot
        val node =
            compose
                .onNode(hasContentDescription(label, substring = true))
                .fetchSemanticsNode()
                .boundsInRoot
        return node.translate(-root.left, -root.top)
    }

    /** Pixels in a second of the finished video. */
    private fun scale() = bounds("Zoom, ").width / 2f

    @Test
    fun theFilmMovesUnderTheHandAndATapPicksWithoutMovingIt() = editing {
        val scale = scale()
        timeline().performTouchInput {
            down(Offset(centerX, height * 0.4f))
            repeat(8) { moveBy(Offset(-scale / 4, 0f), delayMillis = 32) }
            advanceEventTime(400)
            up()
        }
        val moved = compose.runOnIdle { model.outputTime }
        assertTrue("$moved", moved in 9.2..10.1)

        timeline().performTouchInput { click(Offset(centerX + 40, height * 0.4f)) }
        compose.onNode(hasContentDescription("Clip 2", substring = true)).assertIsSelected()
        compose.runOnIdle {
            assertEquals(TimelineSelection.Clip(1), model.selection)
            assertEquals(moved, model.outputTime, 0.001)
        }
    }

    @Test
    fun aHandleTrimsUnderTheFingerAndUndoSaysSo() = editing {
        compose.runOnIdle { model.select(TimelineSelection.Clip(1)) }
        val scale = scale()
        val handle = bounds("Trim start")
        timeline().performTouchInput {
            down(handle.center)
            repeat(10) { moveBy(Offset(scale * 0.2f, 0f), delayMillis = 32) }
            up()
        }
        compose.runOnIdle {
            assertEquals(8.0, model.timeline.clips[0].end, 0.001)
            assertEquals(10.0, model.timeline.clips[1].start, 0.3)
            assertFalse(model.isTrimming)
        }
        compose
            .onNode(hasContentDescription("Undo trim"))
            .performSemanticsAction(SemanticsActions.OnClick)
        compose.runOnIdle { assertEquals(8.0, model.timeline.clips[1].start, 0.001) }
    }

    @Test
    fun aSecondTapSplitsUnderTheFinger() = editing {
        val scale = scale()
        timeline().performTouchInput {
            doubleClick(Offset(centerX - 2 * scale, height * 0.4f))
        }
        compose.runOnIdle {
            assertEquals(3, model.timeline.clips.size)
            assertEquals(6.0, model.timeline.clips[0].end, 0.05)
            assertEquals(8.0, model.outputTime, 0.001)
        }
    }

    @Test
    fun aHeldClipIsLiftedAndDroppedInAnotherPlace() = editing {
        timeline().performTouchInput {
            down(Offset(centerX - 60, height * 0.4f))
            advanceEventTime(viewConfiguration.longPressTimeoutMillis + 100)
            repeat(12) { moveBy(Offset(width / 30f, 0f), delayMillis = 32) }
            up()
        }
        compose.runOnIdle {
            assertEquals(listOf(8.0, 0.0), model.timeline.clips.map { it.start })
            assertEquals(TimelineSelection.Clip(1), model.selection)
        }
        assertNotNull(
            compose
                .onNode(hasContentDescription("Undo clip move"))
                .fetchSemanticsNode()
                .config
                .getOrNull(SemanticsActions.OnClick)
        )
    }

    @Test
    fun aPickedZoomMovesAndResizesUnderTheFinger() = editing {
        val scale = scale()
        timeline().performTouchInput { click(bounds("Zoom, ").center) }
        compose.runOnIdle { assertEquals(TimelineSelection.Zoom(0), model.selection) }
        val zoom = bounds("Zoom, ")
        timeline().performTouchInput {
            down(zoom.center)
            repeat(10) { moveBy(Offset(scale * 0.3f, 0f), delayMillis = 32) }
            up()
        }
        compose.runOnIdle {
            val moved = model.project.zoomSegments.single()
            assertEquals(12.0, moved.start, 0.4)
            assertEquals(2.0, moved.duration, 0.001)
        }
        compose
            .onNode(hasContentDescription("Undo zoom move"))
            .performSemanticsAction(SemanticsActions.OnClick)
        compose.runOnIdle { assertEquals(9.0, model.project.zoomSegments.single().start, 0.001) }
    }

    @Test
    fun aPinchOverTheHandKeepsTheMomentUnderIt() = editing {
        val before = scale()
        timeline().performTouchInput {
            val y = height * 0.4f
            pinch(
                start0 = Offset(centerX - 40, y),
                end0 = Offset(centerX - 80, y),
                start1 = Offset(centerX + 40, y),
                end1 = Offset(centerX + 80, y),
            )
        }
        assertTrue(scale() > before * 1.5f)
        compose.runOnIdle { assertEquals(8.0, model.outputTime, 0.001) }
    }

    @Test
    fun aShorterWindowPutsTheLanesAwayAndATallerOneBringsThemBack() = editing {
        val zoom = compose.onNode(hasContentDescription("Zoom, ", substring = true))
        zoom.assertExists()

        room = 480.dp
        zoom.assertDoesNotExist()

        room = Dp.Infinity
        zoom.assertExists()
    }

    @Test
    fun everythingAFingerDoesHasAnAction() = editing {
        val actions = { label: String ->
            compose
                .onNode(hasContentDescription(label, substring = true))
                .fetchSemanticsNode()
                .config
                .getOrNull(SemanticsActions.CustomActions)
                .orEmpty()
        }
        assertEquals(
            listOf("Move later", "Delete"),
            actions("Clip 1").map { it.label },
        )
        compose.runOnIdle { model.seek(4.0) }
        assertEquals("Split at the playhead", actions("Clip 1").first().label)
        compose.runOnIdle { model.seek(9.0) }
        val later = actions("Zoom, ").single { it.label == "Move later" }
        compose.runOnIdle { later.action() }
        compose.runOnIdle { assertEquals(9.25, model.project.zoomSegments[0].start, 0.001) }
        val spoken =
            compose
                .onNode(hasTestTag("studio-timeline"))
                .fetchSemanticsNode()
                .config[SemanticsProperties.StateDescription]
        assertTrue(spoken, spoken.startsWith("0:09 of "))
    }
}
