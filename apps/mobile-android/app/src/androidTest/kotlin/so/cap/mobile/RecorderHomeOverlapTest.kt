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
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.dp
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.features.record.RecorderDialMode
import so.cap.mobile.features.record.RecorderHome
import so.cap.mobile.features.record.RecorderNotice
import so.cap.mobile.features.record.RecorderNoticeAction
import so.cap.mobile.features.record.RecorderVisualPhase

class RecorderHomeOverlapTest {
    @get:Rule val compose = createAndroidComposeRule<DesignSystemTestActivity>()

    @Test
    fun recorderHomeControlsDoNotOverlapAt412Dp() {
        assertRecorderHomeIsClear(width = 412, fontScale = 1f)
    }

    @Test
    fun recorderHomeControlsDoNotOverlapAt360Dp() {
        assertRecorderHomeIsClear(width = 360, fontScale = 1f)
    }

    @Test
    fun recorderHomeControlsDoNotOverlapAtTheLargestFontScale() {
        assertRecorderHomeIsClear(width = 412, fontScale = 2f)
    }

    private fun assertRecorderHomeIsClear(width: Int, fontScale: Float) {
        var phase by mutableStateOf(RecorderVisualPhase.Idle)
        var notice by mutableStateOf<RecorderNotice?>(null)
        compose.setContent {
            val density = LocalDensity.current
            CompositionLocalProvider(
                LocalDensity provides Density(density.density, fontScale = fontScale)
            ) {
                CapTheme(darkTheme = true) {
                    Box(Modifier.requiredWidth(width.dp).requiredHeight(915.dp)) {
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
                            onMode = {},
                            phase = phase,
                            readout = if (phase == RecorderVisualPhase.Countdown) "3" else "0:10",
                            caption =
                                if (phase == RecorderVisualPhase.Countdown) {
                                    "Tap the shutter to cancel."
                                } else {
                                    "Uploads while you record. The link is ready when you stop."
                                },
                            clock = "0:10",
                            microphoneOn = true,
                            cameraOn = notice == null,
                            cameraVisible = true,
                            cameraInteractive = false,
                            readoutWarning = false,
                            accessoryVisible =
                                phase == RecorderVisualPhase.Idle ||
                                    phase == RecorderVisualPhase.Saved,
                            shutterEnabled = true,
                            screenshot = true,
                            saved = false,
                            onShutter = {},
                            onPause = {},
                            onMicrophone = {},
                            onCamera = {},
                            onLibrary = {},
                            onSettings = {},
                            accountName = "Richie",
                            accountImageUrl = null,
                            notice = notice,
                            dialAccessory = {
                                Box(
                                    Modifier.width(240.dp)
                                        .height(48.dp)
                                        .testTag("recorder-dial-accessory")
                                )
                            },
                        ) {
                            Box(Modifier.width(40.dp).height(40.dp))
                        }
                    }
                }
            }
        }
        compose.waitForIdle()
        assertClearOfDial("recorder-timer-caption")

        RecorderVisualPhase.entries.forEach { nextPhase ->
            compose.runOnIdle {
                notice = null
                phase = nextPhase
            }
            compose.waitForIdle()
            assertClearOfDial("recorder-timer-caption")
        }

        compose.runOnIdle {
            phase = RecorderVisualPhase.Idle
            notice =
                RecorderNotice(
                    title = "Cap needs your camera",
                    message =
                        "Cap records the bubble in the corner. Nothing is filmed until you press the shutter.",
                    primary = RecorderNoticeAction("Allow camera") {},
                    secondary = RecorderNoticeAction("Use screen") {},
                )
        }
        compose.waitForIdle()
        compose.onNodeWithTag("recorder-timer-caption").assertDoesNotExist()
        assertClearOfDial("recorder-permission")
    }

    private fun assertClearOfDial(subjectTag: String) {
        val subject = bounds(subjectTag)
        val dialClearance = bounds("recorder-dial-clearance")
        assertTrue(
            "$subjectTag $subject crosses the dial clearance $dialClearance",
            subject.bottom <= dialClearance.top + 0.5f,
        )
        val obstacles =
            listOf(
                "recorder-dial-label-INSTANT",
                "recorder-dial-label-STUDIO",
                "recorder-dial-label-SCREENSHOT",
                "recorder-shutter",
                "recorder-camera",
            )
        obstacles.forEach { tag ->
            val obstacle = boundsOrNull(tag) ?: return@forEach
            assertFalse(
                "$subjectTag $subject intersects $tag $obstacle",
                subject.intersects(obstacle),
            )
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
