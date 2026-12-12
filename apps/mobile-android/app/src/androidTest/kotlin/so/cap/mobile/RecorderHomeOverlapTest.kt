package so.cap.mobile

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.requiredHeight
import androidx.compose.foundation.layout.requiredWidth
import androidx.compose.foundation.layout.width
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.graphics.toPixelMap
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsNode
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.semantics.getOrNull
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.captureToImage
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.dp
import androidx.test.platform.app.InstrumentationRegistry
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import so.cap.mobile.app.RecentRecording
import so.cap.mobile.app.RecentStatus
import so.cap.mobile.designsystem.CapColorTokens
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.features.record.FailedRecordingsButton
import so.cap.mobile.features.record.MinuteDial
import so.cap.mobile.features.record.RecorderCameraFlipButton
import so.cap.mobile.features.record.RecorderDialMode
import so.cap.mobile.features.record.RecorderHome
import so.cap.mobile.features.record.RecorderNotice
import so.cap.mobile.features.record.RecorderNoticeAction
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
    fun aShortWindowKeepsRecoverySeparateFromTheStudioAndCameraControls() {
        showRecorderHome(
            width = 320,
            height = 560,
            fontScale = 2f,
            darkTheme = false,
            failed = true,
        )
        compose.onNodeWithTag("failedRecordings").performScrollTo().assertIsDisplayed()
        val failure = bounds("failedRecordings")
        val density =
            InstrumentationRegistry.getInstrumentation()
                .targetContext
                .resources
                .displayMetrics
                .density
        assertTrue("recovery target is too small", failure.height >= 48f * density - 1f)
        for (tag in
            listOf(
                "recorder-dial-accessory",
                "recorder-camera",
                "recorder-library",
                "recorder-shutter",
            )) {
            assertFalse("failed recordings overlaps $tag", failure.intersects(bounds(tag)))
        }
        compose.onNodeWithTag("recorder-shutter").assertIsDisplayed()
        assertEveryTextNodeIsFullyDrawn()
    }

    @Test
    fun cameraActionsAreVisibleBeforeScrollingOnAShortWindowAtDoubleText() {
        notice = cameraNotice.copy(message = "The camera records you, not your screen.")
        showRecorderHome(width = 320, height = 600, fontScale = 2f, darkTheme = true)
        compose.onNode(hasText("Allow camera")).assertIsDisplayed().assertIsEnabled()
        compose.onNode(hasText("Use screen")).assertIsDisplayed().assertIsEnabled()
        compose.onNodeWithTag("recorder-shutter").assertDoesNotExist()
        assertEveryTextNodeIsFullyDrawn()
    }

    @Test
    fun aWideShortDialKeepsTheSubtitleBelowTheRuler() {
        compose.setContent {
            val density = LocalDensity.current
            CompositionLocalProvider(
                LocalDensity provides Density(density.density, fontScale = 2f)
            ) {
                CapTheme(darkTheme = true) {
                    Box(
                        Modifier.requiredWidth(560.dp).requiredHeight(250.dp),
                        propagateMinConstraints = true,
                    ) {
                        MinuteDial("0:00", 0L, "Uploads as you record.", false)
                    }
                }
            }
        }
        val ruler = bounds("recorder-compact-ruler")
        val caption =
            compose.onNode(hasText("Uploads as you record.")).fetchSemanticsNode().boundsInRoot
        assertTrue("caption overlaps the ruler", caption.top >= ruler.bottom)
        assertEveryTextNodeIsFullyDrawn()
    }

    @Test
    fun aPermissionNoticeOnAShortScreenStaysClearOfTheDialAndScrolls() {
        notice = cameraNotice
        showRecorderHome(width = 360, height = 640, fontScale = 1f, darkTheme = true)
        compose.waitForIdle()

        assertClearOfDial("recorder-permission")
        compose.onNode(hasText("Allow camera")).performScrollTo().assertIsDisplayed()
        compose.onNode(hasText("Use screen")).performScrollTo().assertIsDisplayed()
        assertClearOfDial("recorder-permission")
    }

    @Test
    fun aPermissionNoticeInA480DpLandscapeWindowKeepsItsButtonsClearOfTheDial() {
        assertShortLandscapeNotice(height = 480)
    }

    @Test
    fun aPermissionNoticeInA540DpLandscapeWindowKeepsItsButtonsClearOfTheDial() {
        assertShortLandscapeNotice(height = 540)
    }

    private fun assertShortLandscapeNotice(height: Int) {
        notice = cameraNotice
        showRecorderHome(width = 600, height = height, fontScale = 1f, darkTheme = true)
        compose.waitForIdle()

        compose.onNodeWithTag("recorder-permission").assertIsDisplayed()
        listOf("Allow camera", "Use screen").forEach { action ->
            compose.onNode(hasText(action)).performScrollTo().assertIsDisplayed()
            assertClearOfDial("recorder-permission")
            assertFalse(
                "recorder-permission crosses recorder-dial-accessory",
                bounds("recorder-permission").intersects(bounds("recorder-dial-accessory")),
            )
        }

        compose.onNode(hasContentDescription("Studio Mode")).performScrollTo().assertIsDisplayed()
        compose.onNode(hasContentDescription("Studio Mode")).performClick()
        assertEquals("STUDIO", chosenMode)
        assertClearOfDial("recorder-permission")
    }

    @Test
    fun aCameraErrorOnAShortScreenStaysReadable() {
        assertCameraErrorIsReadable(width = 360, height = 640)
    }

    @Test
    fun aCameraErrorInA540DpLandscapeWindowStaysReadable() {
        assertCameraErrorIsReadable(width = 600, height = 540)
    }

    private fun assertCameraErrorIsReadable(width: Int, height: Int) {
        notice = cameraError
        cameraWithNotice = true
        showRecorderHome(width = width, height = height, fontScale = 1f, darkTheme = true)
        compose.waitForIdle()

        compose.onNodeWithTag("recorder-permission").assertIsDisplayed()
        listOf(cameraError.title, cameraError.message).forEach { text ->
            compose.onNode(hasText(text)).performScrollTo().assertIsDisplayed()
            assertClearOfDial("recorder-permission")
        }
    }

    private var phase by mutableStateOf(RecorderVisualPhase.Idle)
    private var readout by mutableStateOf("0:00")
    private var notice by mutableStateOf<RecorderNotice?>(null)
    private var cameraWithNotice by mutableStateOf(false)
    private var chosenMode: String? = null

    private val cameraError =
        RecorderNotice(
            title = "Camera unavailable",
            message = "Another app is using the camera.",
        )

    private val cameraNotice =
        RecorderNotice(
            title = "Cap needs your camera",
            message =
                "Cap records the bubble in the corner. Nothing is filmed until you press the shutter.",
            primary = RecorderNoticeAction("Allow camera") {},
            secondary = RecorderNoticeAction("Use screen") {},
        )

    private fun assertRecorderHomeIsClear(width: Int, fontScale: Float, darkTheme: Boolean) {
        showRecorderHome(width, height = 915, fontScale, darkTheme)
        compose.waitForIdle()
        listOf("0:00", "12:34", "1:23:45").forEach { candidate ->
            compose.runOnIdle { readout = candidate }
            compose.waitForIdle()
            assertTextIsFullyDrawn(candidate)
            assertEveryTextNodeIsFullyDrawn()
        }
        assertClearOfDial("recorder-timer-caption")
        assertDialKeepsTimeClearOfTheModes()
        assertCameraBubbleKeepsItsDesignPosition()
        assertCameraFlipControlIsAccessible(darkTheme)

        RecorderVisualPhase.entries.forEach { nextPhase ->
            compose.runOnIdle {
                notice = null
                phase = nextPhase
            }
            compose.waitForIdle()
            assertClearOfDial("recorder-timer-caption")
            assertEveryTextNodeIsFullyDrawn()
        }

        compose.runOnIdle {
            phase = RecorderVisualPhase.Idle
            notice = cameraNotice
        }
        compose.waitForIdle()
        compose.onNodeWithTag("recorder-timer-caption").assertDoesNotExist()
        compose.onNodeWithTag("recorder-camera-flip").assertDoesNotExist()
        assertClearOfDial("recorder-permission")
        assertEveryTextNodeIsFullyDrawn()
    }

    private fun showRecorderHome(
        width: Int,
        height: Int,
        fontScale: Float,
        darkTheme: Boolean,
        failed: Boolean = false,
    ) {
        compose.setContent {
            val density = LocalDensity.current
            CompositionLocalProvider(
                LocalDensity provides Density(density.density, fontScale = fontScale)
            ) {
                CapTheme(darkTheme = darkTheme) {
                    Box(Modifier.requiredWidth(width.dp).requiredHeight(height.dp)) {
                        RecorderHome(
                            modes =
                                listOf(
                                    RecorderDialMode("INSTANT", "Instant Mode", "Instant"),
                                    RecorderDialMode("STUDIO", "Studio Mode", "Studio"),
                                    RecorderDialMode(
                                        "SCREENSHOT",
                                        "Screenshot Mode",
                                        "Screenshot",
                                    ),
                                ),
                            mode = "SCREENSHOT",
                            onMode = { chosenMode = it },
                            phase = phase,
                            readout = if (phase == RecorderVisualPhase.Countdown) "3" else readout,
                            caption =
                                if (phase == RecorderVisualPhase.Countdown) {
                                    "Tap the shutter to cancel."
                                } else {
                                    "Uploads while you record. The link is ready when you stop."
                                },
                            clock = "0:10",
                            microphoneOn = true,
                            cameraOn = notice == null || cameraWithNotice,
                            cameraVisible = true,
                            cameraInteractive = false,
                            readoutWarning = false,
                            accessoryVisible =
                                phase == RecorderVisualPhase.Idle ||
                                    phase == RecorderVisualPhase.Saved,
                            shutterEnabled = true,
                            screenshot = true,
                            saved = false,
                            latestCap = null,
                            onShutter = {},
                            onPause = {},
                            onMicrophone = {},
                            onCamera = {},
                            onLibrary = {},
                            onSettings = {},
                            accountName = "Richie",
                            notice = notice,
                            uploadRecovery = {
                                if (failed) {
                                    FailedRecordingsButton(
                                        listOf(
                                            RecentRecording(
                                                "failed",
                                                RecentStatus.Failed("Offline"),
                                            )
                                        )
                                    ) {}
                                }
                            },
                            dialAccessory = {
                                Box(
                                    Modifier.width(240.dp)
                                        .height(48.dp)
                                        .testTag("recorder-dial-accessory")
                                )
                            },
                        ) {
                            RecorderCameraFlipButton(
                                visible = notice == null,
                                facingBack = false,
                                enabled = true,
                                onClick = {},
                            )
                        }
                    }
                }
            }
        }
    }

    private fun assertCameraFlipControlIsAccessible(darkTheme: Boolean) {
        val node = compose.onNodeWithTag("recorder-camera-flip", useUnmergedTree = true)
        node.assertIsDisplayed()
        compose
            .onNode(hasContentDescription("Switch to back camera"), useUnmergedTree = true)
            .assertIsDisplayed()
        val density =
            InstrumentationRegistry.getInstrumentation()
                .targetContext
                .resources
                .displayMetrics
                .density
        val bounds = node.fetchSemanticsNode().boundsInRoot
        assertEquals(
            "camera flip width is not a 48 dp touch target",
            (48f * density).toDouble(),
            (bounds.right - bounds.left).toDouble(),
            1.0,
        )
        assertEquals(
            "camera flip height is not a 48 dp touch target",
            (48f * density).toDouble(),
            (bounds.bottom - bounds.top).toDouble(),
            1.0,
        )
        val icon =
            if (darkTheme) CapColorTokens.Frost.toArgb() else CapColorTokens.Midnight.toArgb()
        val background =
            if (darkTheme) CapColorTokens.QuietFillDark.toArgb()
            else CapColorTokens.QuietFillLight.toArgb()
        val pixels = node.captureToImage().toPixelMap()
        var iconPixels = 0
        for (x in 0 until pixels.width) {
            for (y in 0 until pixels.height) {
                if (pixels[x, y].toArgb() == icon) iconPixels++
            }
        }
        assertTrue(
            "camera flip icon does not use the theme text colour; only $iconPixels exact pixels were drawn",
            iconPixels >= 20,
        )
        val contrast = contrastRatio(icon, background)
        assertTrue(
            "camera flip icon contrast is ${"%.2f".format(contrast)}:1",
            contrast >= 3.0,
        )
    }

    private fun contrastRatio(first: Int, second: Int): Double {
        val brighter = maxOf(luminance(first), luminance(second))
        val darker = minOf(luminance(first), luminance(second))
        return (brighter + 0.05) / (darker + 0.05)
    }

    private fun luminance(argb: Int): Double {
        fun channel(value: Int): Double {
            val srgb = value / 255.0
            return if (srgb <= 0.03928) srgb / 12.92 else Math.pow((srgb + 0.055) / 1.055, 2.4)
        }
        return 0.2126 * channel((argb shr 16) and 0xff) +
            0.7152 * channel((argb shr 8) and 0xff) +
            0.0722 * channel(argb and 0xff)
    }

    private fun assertDialKeepsTimeClearOfTheModes() {
        val scale = bounds("recorder-minute-scale")
        val time = bounds("recorder-timer-caption")
        assertTrue("dial has no area", scale.width > 0f && scale.height > 0f)
        assertTrue("readout $time misses the centre of $scale", time.contains(scale.center))
        assertEquals("scale is circular", scale.width.toDouble(), scale.height.toDouble(), 1.0)
        assertClearOfDial("recorder-minute-scale")
    }

    private fun assertCameraBubbleKeepsItsDesignPosition() {
        val camera = bounds("recorder-camera")
        val flip = bounds("recorder-camera-flip")
        val density =
            InstrumentationRegistry.getInstrumentation()
                .targetContext
                .resources
                .displayMetrics
                .density
        assertEquals(
            "camera and flip share a row",
            flip.center.y.toDouble(),
            camera.center.y.toDouble(),
            1.0,
        )
        assertEquals("camera is circular", camera.width.toDouble(), camera.height.toDouble(), 1.0)
        assertTrue("camera target is too small", camera.width >= 48f * density - 1f)
        assertTrue("camera overlaps its flip control", camera.right <= flip.left)
        assertTrue(
            "camera crosses the minute scale",
            bounds("recorder-minute-scale").bottom <= camera.top,
        )
        assertTrue("camera crosses the shutter", camera.bottom <= bounds("recorder-shutter").top)
    }

    private fun assertTextIsFullyDrawn(text: String) {
        val nodes = compose.onAllNodes(hasText(text), useUnmergedTree = true).fetchSemanticsNodes()
        assertTrue("expected $text to be present", nodes.isNotEmpty())
        nodes.forEach(::assertTextNodeIsFullyDrawn)
    }

    private fun assertEveryTextNodeIsFullyDrawn() {
        val nodes =
            compose
                .onAllNodes(
                    SemanticsMatcher.keyIsDefined(SemanticsProperties.Text),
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

    private fun assertClearOfDial(subjectTag: String) {
        val subject = bounds(subjectTag)
        val obstacles =
            listOf(
                "recorder-dial-label-INSTANT",
                "recorder-dial-label-STUDIO",
                "recorder-dial-label-SCREENSHOT",
                "recorder-shutter",
                "recorder-camera",
                "recorder-camera-flip",
                "recorder-dial-accessory",
                "failedRecordings",
            )
        obstacles.forEach { tag ->
            val obstacle = boundsOrNull(tag) ?: return@forEach
            assertFalse(
                "$subjectTag $subject intersects $tag $obstacle",
                subject.intersects(obstacle),
            )
        }
        val camera = boundsOrNull("recorder-camera")
        val dial = boundsOrNull("recorder-minute-scale")
        if (camera != null && dial != null) {
            assertFalse("camera $camera intersects the minute scale $dial", camera.intersects(dial))
        }
        val accessory = boundsOrNull("recorder-dial-accessory")
        if (accessory != null) {
            listOf("recorder-dial-label-SCREENSHOT", "recorder-shutter", "recorder-camera")
                .forEach { tag ->
                    val obstacle = boundsOrNull(tag) ?: return@forEach
                    assertFalse(
                        "recorder-dial-accessory $accessory intersects $tag $obstacle",
                        accessory.intersects(obstacle),
                    )
                }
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
