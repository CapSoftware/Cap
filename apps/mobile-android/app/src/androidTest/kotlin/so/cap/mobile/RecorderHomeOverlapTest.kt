package so.cap.mobile

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.requiredHeight
import androidx.compose.foundation.layout.requiredWidth
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsNode
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.semantics.getOrNull
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.click
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onRoot
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.performSemanticsAction
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.test.swipe
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.dp
import kotlin.math.cos
import kotlin.math.sin
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.features.record.CaptureMode
import so.cap.mobile.features.record.RecorderNotice
import so.cap.mobile.features.record.RecorderVisualPhase

class RecorderHomeOverlapTest {
    @get:Rule(order = FreshAppState.OUTERMOST) val fresh = FreshAppState()
    @get:Rule val compose = createAndroidComposeRule<DesignSystemTestActivity>()

    @Test
    fun recorderHomeControlsDoNotOverlapAt412DpInDark() {
        assertRecorderHomeIsClear(width = 412, fontScale = 1f, darkTheme = true)
    }

    @Test
    fun recorderHomeControlsDoNotOverlapAt412DpInLight() {
        assertRecorderHomeIsClear(width = 412, fontScale = 1f, darkTheme = false)
    }

    @Test
    fun recorderHomeControlsDoNotOverlapAt360DpInDark() {
        assertRecorderHomeIsClear(width = 360, fontScale = 1f, darkTheme = true)
    }

    @Test
    fun recorderHomeControlsDoNotOverlapAt360DpInLight() {
        assertRecorderHomeIsClear(width = 360, fontScale = 1f, darkTheme = false)
    }

    @Test
    fun recorderHomeControlsDoNotOverlapAtTheLargestFontScaleInDark() {
        assertRecorderHomeIsClear(width = 412, fontScale = 2f, darkTheme = true)
    }

    @Test
    fun recorderHomeControlsDoNotOverlapAtTheLargestFontScaleInLight() {
        assertRecorderHomeIsClear(width = 412, fontScale = 2f, darkTheme = false)
    }

    @Test
    fun theDialStaysPutThroughEveryModeAndPhase() {
        show(width = 412, height = 915, fontScale = 1f, darkTheme = false)
        val dial = bounds("recorder-minute-scale")
        assertEquals("the dial is round", dial.width, dial.height, 1f)
        for (mode in CaptureMode.entries) {
            compose.runOnIdle { home.mode = mode }
            compose.waitForIdle()
            assertEquals("$mode moves the dial", dial, bounds("recorder-minute-scale"))
        }
        compose.runOnIdle { home.mode = CaptureMode.INSTANT }
        for (phase in RecorderVisualPhase.entries - RecorderVisualPhase.Countdown) {
            compose.runOnIdle { home.phase = phase }
            compose.waitForIdle()
            assertEquals("$phase moves the dial", dial, bounds("recorder-minute-scale"))
        }
    }

    @Test
    fun twoLinesUnderTheDialAreWholeWithSpaceFirstAndLeaveTheDialAlone() {
        show(width = 412, height = 915, fontScale = 1f, darkTheme = false)
        val dial = bounds("recorder-minute-scale")
        compose.runOnIdle {
            home.failed = true
            home.almostFull = true
        }
        compose.waitForIdle()
        assertEquals(dial, bounds("recorder-minute-scale"))
        assertTrue(bounds("recorder-storage").bottom <= bounds("failedRecordings").top + 1f)
        assertTrue(bounds("recorder-storage").top >= dial.bottom - 1f)
        assertEveryTextNodeIsFullyDrawn()
    }

    @Test
    fun twoLinesUnderTheDialAreWholeOnASmallPhone() {
        home.failed = true
        home.almostFull = true
        show(width = 360, height = 640, fontScale = 1f, darkTheme = false)
        assertTrue(bounds("recorder-storage").right <= bounds("failedRecordings").left + 1f)
        assertTouchTarget("recorder-storage")
        assertTouchTarget("failedRecordings")
        assertEveryTextNodeIsFullyDrawn()
        assertNothingOverlaps()
    }

    @Test
    fun theStartDelayCanBeSetWithoutDraggingTheHand() {
        show(width = 412, height = 915, fontScale = 1f, darkTheme = false)
        val delay = compose.onNode(hasContentDescription("Start delay"))
        for (expected in listOf(3, 5, 10)) {
            delay.performSemanticsAction(SemanticsActions.SetProgress) { it(home.delay + 1f) }
            compose.runOnIdle { assertEquals(expected, home.delay) }
        }
        delay.performSemanticsAction(SemanticsActions.OnClick)
        compose.runOnIdle { assertEquals(0, home.delay) }
    }

    @Test
    fun draggingTheHandSetsTheStartDelayAndTappingTheTimeClearsIt() {
        show(width = 412, height = 915, fontScale = 1f, darkTheme = false)
        compose.onNode(hasTestTag("recorder-minute-scale")).performTouchInput {
            fun rim(seconds: Float): Offset {
                val turn = Math.toRadians(seconds * 6.0)
                val reach = width * .44f
                return center +
                    Offset((sin(turn) * reach).toFloat(), (-cos(turn) * reach).toFloat())
            }
            down(rim(0f))
            for (second in 1..5) moveTo(rim(second.toFloat()))
            up()
        }
        compose.runOnIdle { assertEquals(5, home.delay) }
        compose.onNode(hasContentDescription("Start delay")).performTouchInput { click() }
        compose.runOnIdle { assertEquals(0, home.delay) }
    }

    @Test
    fun swipingAnywhereChangesTheMode() {
        show(width = 412, height = 915, fontScale = 1f, darkTheme = false)
        compose.onRoot().performTouchInput {
            swipe(Offset(width * .8f, height * .7f), Offset(width * .2f, height * .7f), 200)
        }
        compose.runOnIdle { assertEquals(CaptureMode.STUDIO, home.mode) }
    }

    @Test
    fun afterARecordingShareStandsAboveTheOtherChoices() {
        home.phase = RecorderVisualPhase.After
        show(width = 412, height = 915, fontScale = 1f, darkTheme = false)
        assertTrue(bounds("afterShare").bottom <= bounds("afterCopy").top + 1f)
        assertTrue(bounds("afterShare").top >= bounds("recorder-minute-scale").bottom)
    }

    @Test
    fun aShortWindowStillReachesTheFailedUploadAndRecords() {
        home.failed = true
        home.mode = CaptureMode.STUDIO
        show(width = 320, height = 560, fontScale = 2f, darkTheme = false)
        compose.onNodeWithTag("recorder-shutter").assertIsDisplayed()
        compose.onNodeWithTag("failedRecordings").performScrollTo().assertIsDisplayed()
        assertTouchTarget("failedRecordings")
        assertNothingOverlaps()
        assertEveryTextNodeIsFullyDrawn()
    }

    @Test
    fun cameraActionsAreVisibleBeforeScrollingOnAShortWindowAtDoubleText() {
        home.notice = cameraNotice
        show(width = 320, height = 600, fontScale = 2f, darkTheme = true)
        compose.onNode(hasText("Allow camera")).assertIsDisplayed().assertIsEnabled()
        compose.onNode(hasText("Use screen")).performScrollTo().assertIsDisplayed()
        assertEveryTextNodeIsFullyDrawn()
    }

    @Test
    fun aNoticeStaysReadableOnAShortScreen() {
        assertNoticeIsReadable(width = 360, height = 640)
    }

    @Test
    fun aNoticeStaysReadableInA480DpLandscapeWindow() {
        assertNoticeIsReadable(width = 600, height = 480)
    }

    @Test
    fun aNoticeStaysReadableInA540DpLandscapeWindow() {
        assertNoticeIsReadable(width = 600, height = 540)
    }

    private fun assertNoticeIsReadable(width: Int, height: Int) {
        home.notice = cameraNotice
        show(width, height, fontScale = 1f, darkTheme = true)
        for (text in listOf(cameraNotice.title, cameraNotice.message, "Allow camera")) {
            compose.onNode(hasText(text)).assertIsDisplayed()
        }
        compose.onNode(hasText("Use screen")).performScrollTo().assertIsDisplayed()
        assertEveryTextNodeIsFullyDrawn()
        assertNothingOverlaps()

        val studio = compose.onNode(hasContentDescription("Studio Mode"))
        if (boundsOrNull("recorder-dial-label-STUDIO") == null) {
            compose.onNode(hasContentDescription("Instant Mode")).performScrollTo().performClick()
            studio.performClick()
        } else {
            studio.performScrollTo().performClick()
        }
        compose.runOnIdle { assertEquals(CaptureMode.STUDIO, home.mode) }
    }

    private val home = RecorderHomeSample()

    private val cameraNotice =
        RecorderNotice(
            title = "Cap needs your camera",
            message = "The camera records you, not your screen.",
        )

    private fun show(width: Int, height: Int, fontScale: Float, darkTheme: Boolean) {
        compose.setContent {
            val density = LocalDensity.current
            CompositionLocalProvider(
                LocalDensity provides Density(density.density, fontScale = fontScale)
            ) {
                CapTheme(darkTheme = darkTheme) {
                    Box(Modifier.requiredWidth(width.dp).requiredHeight(height.dp)) {
                        home.Content()
                    }
                }
            }
        }
        compose.waitForIdle()
    }

    private fun assertRecorderHomeIsClear(width: Int, fontScale: Float, darkTheme: Boolean) {
        show(width, height = 915, fontScale, darkTheme)
        for (mode in CaptureMode.entries) {
            compose.runOnIdle { home.mode = mode }
            assertNothingOverlaps()
            assertEveryTextNodeIsFullyDrawn()
        }
        compose.runOnIdle { home.mode = CaptureMode.INSTANT }
        for (phase in RecorderVisualPhase.entries - RecorderVisualPhase.Countdown) {
            compose.runOnIdle { home.phase = phase }
            for (seconds in listOf(0L, 754L, 5_025L)) {
                compose.runOnIdle { home.elapsedMillis = seconds * 1000 }
                assertNothingOverlaps()
                assertTheTimeSitsInsideTheDial()
                assertEveryTextNodeIsFullyDrawn()
            }
        }
        compose.runOnIdle {
            home.phase = RecorderVisualPhase.Idle
            home.fromCamera = true
        }
        assertTouchTarget("recorder-camera-flip")
        assertNothingOverlaps()
        compose.runOnIdle { home.notice = cameraNotice }
        compose.onNodeWithTag("recorder-readout").assertDoesNotExist()
        assertNothingOverlaps()
        assertEveryTextNodeIsFullyDrawn()
    }

    private fun assertTheTimeSitsInsideTheDial() {
        val dial = bounds("recorder-minute-scale")
        val time = bounds("recorder-readout")
        assertTrue("$time leaves $dial", time.left > dial.left && time.right < dial.right)
        assertTrue("$time leaves $dial", time.top > dial.top && time.bottom < dial.bottom)
        assertEquals("the time is centred", dial.center.x, time.center.x, 1.5f)
    }

    private fun assertTouchTarget(tag: String) {
        val target = 48f * compose.activity.resources.displayMetrics.density
        assertTrue("$tag is too small", bounds(tag).height >= target - 1f)
        assertTrue("$tag is too narrow", bounds(tag).width >= target - 1f)
    }

    private fun assertNothingOverlaps() {
        compose.waitForIdle()
        val shown =
            listOf(
                    "recorder-library",
                    "recorder-dial-label-INSTANT",
                    "recorder-dial-label-STUDIO",
                    "recorder-dial-label-SCREENSHOT",
                    "recorder-minute-scale",
                    "recorder-permission",
                    "failedRecordings",
                    "useScreen",
                    "recording-source",
                    "recorder-camera-flip",
                )
                .mapNotNull { tag -> boundsOrNull(tag)?.let { tag to it } }
                .filter { (_, place) -> place.width > 0f && place.height > 0f }
        for ((index, first) in shown.withIndex()) {
            for (second in shown.drop(index + 1)) {
                if (first.first == "recorder-minute-scale" && second.first == "recorder-permission")
                    continue
                assertFalse("$first crosses $second", first.second.intersects(second.second))
            }
        }
    }

    private fun assertEveryTextNodeIsFullyDrawn() {
        val nodes =
            compose
                .onAllNodes(
                    SemanticsMatcher.keyIsDefined(SemanticsActions.GetTextLayoutResult),
                    useUnmergedTree = true,
                )
                .fetchSemanticsNodes()
        assertTrue("expected recorder text", nodes.isNotEmpty())
        nodes.forEach(::assertTextNodeIsFullyDrawn)
    }

    private fun assertTextNodeIsFullyDrawn(node: SemanticsNode) {
        val layouts = mutableListOf<TextLayoutResult>()
        node.config.getOrNull(SemanticsActions.GetTextLayoutResult)?.action?.invoke(layouts)
        val name = node.config.getOrNull(SemanticsProperties.Text)?.joinToString { it.text }
        assertTrue("$name did not expose its text layout", layouts.isNotEmpty())
        for (layout in layouts) {
            for (line in 0 until layout.lineCount) {
                assertFalse(
                    "$name line $line is clipped horizontally width=${layout.getLineRight(line) - layout.getLineLeft(line)} available=${layout.size.width}",
                    layout.getLineRight(line) - layout.getLineLeft(line) > layout.size.width + 1.5f,
                )
                assertFalse("$name loses lines", layout.didOverflowHeight)
            }
            val truncated = (0 until layout.lineCount).any(layout::isLineEllipsized)
            assertFalse("$name is truncated", truncated)
        }
    }

    private fun bounds(tag: String) =
        compose.onNodeWithTag(tag, useUnmergedTree = true).fetchSemanticsNode().boundsInRoot

    private fun boundsOrNull(tag: String) =
        compose
            .onAllNodes(
                androidx.compose.ui.test.hasTestTag(tag),
                useUnmergedTree = true,
            )
            .fetchSemanticsNodes()
            .firstOrNull()
            ?.boundsInRoot

    private fun Rect.intersects(other: Rect) =
        left < other.right - 0.5f &&
            right > other.left + 0.5f &&
            top < other.bottom - 0.5f &&
            bottom > other.top + 0.5f
}
