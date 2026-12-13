package so.cap.mobile

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.requiredHeight
import androidx.compose.foundation.layout.requiredWidth
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.mutableStateOf
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.toPixelMap
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.assert
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.assertIsOff
import androidx.compose.ui.test.assertIsOn
import androidx.compose.ui.test.captureToImage
import androidx.compose.ui.test.hasAnyAncestor
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.dp
import java.time.Instant
import kotlin.math.abs
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import so.cap.kit.CapSummary
import so.cap.mobile.designsystem.CapColorTokens
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.features.record.RecorderCameraFlipButton
import so.cap.mobile.features.record.RecorderDialMode
import so.cap.mobile.features.record.RecorderHome
import so.cap.mobile.features.record.RecorderVisualPhase

class RecorderHomeEntryTest {
    @get:Rule(order = FreshAppState.OUTERMOST) val fresh = FreshAppState()
    @get:Rule val compose = createAndroidComposeRule<DesignSystemTestActivity>()

    @Test
    fun withoutCapsTheLibraryTileShowsALibraryGlyphInDark() {
        assertEmptyLibraryTile(darkTheme = true)
    }

    @Test
    fun withoutCapsTheLibraryTileShowsALibraryGlyphInLight() {
        assertEmptyLibraryTile(darkTheme = false)
    }

    @Test
    fun theLatestCapIsNamedAndFramedWhileItsThumbnailLoads() {
        show(darkTheme = true, latestCap = cap, saved = true)

        compose
            .onNode(hasTestTag("recorder-library"))
            .assertIsDisplayed()
            .assert(hasContentDescription("Open the library"))
            .assert(
                SemanticsMatcher.expectValue(
                    SemanticsProperties.StateDescription,
                    "Latest Cap: Quarterly walkthrough",
                )
            )
        compose.onNodeWithTag("recorder-library-thumbnail", useUnmergedTree = true).assertExists()
        compose.onNodeWithTag("recorder-library-new").assertIsDisplayed()
        assertNoMockArtwork("recorder-library")
    }

    @Test
    fun aCameraBubbleWithoutFramesNeverDrawsAFace() {
        show(darkTheme = true, latestCap = null, saved = false)

        val toggle = hasContentDescription("Camera preview. Tap to turn the camera off")
        compose.onAllNodes(toggle and hasClickAction(), useUnmergedTree = true).assertCountEquals(1)
        compose
            .onAllNodes(hasAnyAncestor(toggle) and hasClickAction(), useUnmergedTree = true)
            .assertCountEquals(0)
        assertNoMockArtwork("recorder-camera")
        val pixels =
            compose
                .onNodeWithTag("recorder-camera", useUnmergedTree = true)
                .captureToImage()
                .toPixelMap()
        val centre = pixels[pixels.width / 2, pixels.height / 4]
        assertTrue(
            "the bubble shows the quiet fill until the camera's first frame, not $centre",
            centre.isNear(Color(0xFF2A2A2A)),
        )
    }

    @Test
    fun anUnavailableMicrophoneIsOffAndDisabledWhileLiveAndPaused() {
        val phase = mutableStateOf(RecorderVisualPhase.Live)
        compose.setContent {
            CapTheme(darkTheme = true) {
                Home(latestCap = null, saved = false, phase = phase.value, microphoneOn = null)
            }
        }
        val mic = compose.onNode(hasContentDescription("Microphone"))
        mic.performScrollTo().assertIsDisplayed().assertIsOff().assertIsNotEnabled()
        compose.runOnIdle { phase.value = RecorderVisualPhase.Paused }
        mic.assertIsOff().assertIsNotEnabled()
        compose.onNode(hasContentDescription("Mute microphone")).assertDoesNotExist()
    }

    @Test
    fun aWorkingMutedMicrophoneCanBeEnabledWhilePaused() {
        compose.setContent {
            CapTheme(darkTheme = true) {
                Home(
                    latestCap = null,
                    saved = false,
                    phase = RecorderVisualPhase.Paused,
                    microphoneOn = false,
                )
            }
        }
        compose
            .onNode(hasContentDescription("Microphone"))
            .performScrollTo()
            .assertIsDisplayed()
            .assertIsOff()
            .assertIsEnabled()
    }

    @Test
    fun cameraVideoOnlyStatusSurvivesPauseAndClearsForTheNextTake() {
        val live = RecorderVisualPhase.Live
        val phase = mutableStateOf(live)
        val microphone = mutableStateOf<Boolean?>(true)
        compose.setContent {
            CapTheme(darkTheme = false) {
                Home(
                    latestCap = null,
                    saved = false,
                    phase = phase.value,
                    microphoneOn = microphone.value,
                    cameraMode = true,
                )
            }
        }
        val mic = compose.onNode(hasContentDescription("Microphone"))
        val mute = compose.onNode(hasContentDescription("Mute microphone"))
        mute.assertIsOn().assertIsEnabled()
        compose.runOnIdle { microphone.value = null }
        for (step in listOf(live, RecorderVisualPhase.Paused, live)) {
            compose.runOnIdle { phase.value = step }
            mic.assertIsDisplayed()
                .assertIsOff()
                .assertIsNotEnabled()
                .assert(SemanticsMatcher.expectValue(SemanticsProperties.Role, Role.Switch))
                .assert(videoOnlyState)
            compose.onNode(hasText(VIDEO_ONLY), useUnmergedTree = true).assertIsDisplayed()
            mute.assertDoesNotExist()
        }
        compose.runOnIdle { phase.value = RecorderVisualPhase.Saved }
        assertNoVideoOnlyStatus()
        compose.runOnIdle {
            phase.value = live
            microphone.value = false
        }
        mic.assertIsOff().assertIsEnabled()
        assertNoVideoOnlyStatus()
        compose.runOnIdle { phase.value = RecorderVisualPhase.Paused }
        mic.assertIsOff().assertIsEnabled()
        assertNoVideoOnlyStatus()
        compose.runOnIdle { microphone.value = true }
        mute.assertIsOn().assertIsEnabled()
        assertNoVideoOnlyStatus()
    }

    @Test
    fun aDisabledMicrophoneDoesNotClaimScreenOrStudioPlaybackIsSilent() {
        val mode = mutableStateOf("INSTANT")
        compose.setContent {
            CapTheme(darkTheme = true) {
                Home(
                    latestCap = null,
                    saved = false,
                    phase = RecorderVisualPhase.Live,
                    microphoneOn = null,
                    mode = mode.value,
                )
            }
        }
        for (source in listOf("INSTANT", "STUDIO")) {
            compose.runOnIdle { mode.value = source }
            compose.onNode(hasContentDescription("Microphone")).assertIsOff().assertIsNotEnabled()
            assertNoVideoOnlyStatus()
        }
    }

    @Test
    fun cameraVideoOnlyWrapsAtLargeTypeWithoutDimmingOrCoveringTheActions() {
        compose.setContent {
            val density = LocalDensity.current
            CompositionLocalProvider(LocalDensity provides Density(density.density, 2f)) {
                CapTheme(darkTheme = true) {
                    Box(Modifier.requiredWidth(320.dp).requiredHeight(600.dp)) {
                        Home(
                            latestCap = null,
                            saved = false,
                            phase = RecorderVisualPhase.Live,
                            microphoneOn = null,
                            cameraMode = true,
                        )
                    }
                }
            }
        }
        val text = compose.onNode(hasText(VIDEO_ONLY), useUnmergedTree = true)
        text.performScrollTo().assertIsDisplayed()
        val node = text.fetchSemanticsNode()
        val layouts = mutableListOf<TextLayoutResult>()
        node.config[SemanticsActions.GetTextLayoutResult].action?.invoke(layouts)
        val layout = layouts.single()
        assertTrue(layout.lineCount > 1)
        assertFalse(layout.hasVisualOverflow)
        assertFalse((0 until layout.lineCount).any(layout::isLineEllipsized))
        assertTrue(node.boundsInRoot.height >= layout.size.height - 1f)
        val pixels = text.captureToImage().toPixelMap()
        assertTrue(
            (0 until pixels.height).any { y ->
                (0 until pixels.width).any { x -> pixels[x, y].isNear(CapColorTokens.Frost) }
            }
        )
        val target = 48f * compose.activity.resources.displayMetrics.density
        val mic = compose.onNode(hasContentDescription("Microphone")).fetchSemanticsNode()
        assertTrue(mic.boundsInRoot.height >= target - 1f)
        for (action in listOf("Pause recording", "Stop recording")) {
            val button = compose.onNode(hasContentDescription(action)).assertIsDisplayed()
            val bounds = button.fetchSemanticsNode().boundsInRoot
            assertTrue(bounds.top >= mic.boundsInRoot.bottom)
            assertTrue(bounds.height >= target - 1f && bounds.width >= target - 1f)
        }
    }

    private val videoOnlyState =
        SemanticsMatcher.expectValue(
            SemanticsProperties.StateDescription,
            "Recording video without sound.",
        )

    private fun assertNoVideoOnlyStatus() {
        compose.onNode(hasText(VIDEO_ONLY), useUnmergedTree = true).assertDoesNotExist()
        compose.onNode(videoOnlyState).assertDoesNotExist()
    }

    private fun assertEmptyLibraryTile(darkTheme: Boolean) {
        show(darkTheme = darkTheme, latestCap = null, saved = false)

        compose
            .onNode(hasTestTag("recorder-library"))
            .assertIsDisplayed()
            .assert(hasContentDescription("Open the library"))
        compose.onNodeWithTag("recorder-library-glyph", useUnmergedTree = true).assertExists()
        assertNoMockArtwork("recorder-library")
    }

    private fun assertNoMockArtwork(tag: String) {
        val pixels =
            compose.onNodeWithTag(tag, useUnmergedTree = true).captureToImage().toPixelMap()
        val mock = listOf(BarChartSlate, BarChartTile, PlaceholderFace)
        for (x in 0 until pixels.width) {
            for (y in 0 until pixels.height) {
                val pixel = pixels[x, y]
                mock.forEach { colour ->
                    assertTrue(
                        "$tag draws mock artwork $colour at $x,$y",
                        !pixel.isNear(colour),
                    )
                }
            }
        }
    }

    private fun Color.isNear(other: Color): Boolean =
        alpha > 0.9f &&
            abs(red - other.red) < 0.02f &&
            abs(green - other.green) < 0.02f &&
            abs(blue - other.blue) < 0.02f

    private fun show(darkTheme: Boolean, latestCap: CapSummary?, saved: Boolean) {
        compose.setContent {
            CapTheme(darkTheme = darkTheme) {
                Box(Modifier.requiredWidth(412.dp).requiredHeight(915.dp)) {
                    Home(latestCap = latestCap, saved = saved)
                }
            }
        }
        compose.waitForIdle()
    }

    @Composable
    private fun Home(
        latestCap: CapSummary?,
        saved: Boolean,
        phase: RecorderVisualPhase =
            if (saved) RecorderVisualPhase.Saved else RecorderVisualPhase.Idle,
        microphoneOn: Boolean? = true,
        cameraMode: Boolean = false,
        mode: String = if (cameraMode) "INSTANT" else "STUDIO",
    ) {
        RecorderHome(
            modes =
                listOf(
                    RecorderDialMode("INSTANT", "Instant Mode", "Instant"),
                    RecorderDialMode("STUDIO", "Studio Mode", "Studio"),
                    RecorderDialMode("SCREENSHOT", "Screenshot Mode", "Screenshot"),
                ),
            mode = mode,
            onMode = {},
            phase = phase,
            readout = "0:00",
            caption =
                if (cameraMode) "Recording"
                else "Screen, camera and voice on separate tracks. Edit before anything uploads.",
            clock = "0:00",
            microphoneOn = microphoneOn,
            cameraRecording =
                cameraMode &&
                    (phase == RecorderVisualPhase.Live || phase == RecorderVisualPhase.Paused),
            cameraOn = true,
            cameraVisible = true,
            cameraInteractive = !cameraMode,
            cameraPreview =
                if (cameraMode) {
                    { Box(it) }
                } else null,
            onConfirmCameraDiscard = {},
            accessory = {
                if (cameraMode) {
                    RecorderCameraFlipButton(
                        visible = true,
                        facingBack = false,
                        enabled = true,
                        onClick = {},
                    )
                }
            },
            readoutWarning = false,
            accessoryVisible = true,
            shutterEnabled = true,
            screenshot = false,
            saved = saved,
            latestCap = latestCap,
            onShutter = {},
            onPause = {},
            onMicrophone = {},
            onCamera = {},
            onLibrary = {},
            onSettings = {},
            accountName = "Richie McIlroy",
        )
    }

    private companion object {
        const val VIDEO_ONLY = "Microphone unavailable · Video only"
        val BarChartSlate = Color(0xFF55657A)
        val BarChartTile = Color(0xFFE4EAF0)
        val PlaceholderFace = Color(0xFFC8A084)

        val cap =
            CapSummary(
                id = "cap_latest",
                shareUrl = "https://cap.so/s/cap_latest",
                title = "Quarterly walkthrough",
                createdAt = Instant.parse("2026-12-05T10:00:00.000Z"),
                updatedAt = Instant.parse("2026-12-05T10:00:00.000Z"),
                ownerId = "user_richie",
                ownerName = "Richie",
                durationSeconds = 42.0,
                thumbnailUrl = "https://cap.so/api/thumbnail/cap_latest.jpg",
                thumbnailCacheKey = null,
                folderId = null,
                isPublic = true,
                upload = null,
                ownedByCurrentUser = true,
            )
    }
}
