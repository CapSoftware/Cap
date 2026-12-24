package so.cap.mobile

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.requiredHeight
import androidx.compose.foundation.layout.requiredWidth
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.toPixelMap
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.assert
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.assertIsOff
import androidx.compose.ui.test.assertIsOn
import androidx.compose.ui.test.captureToImage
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
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import so.cap.kit.CapSummary
import so.cap.mobile.designsystem.CapColorTokens
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.features.record.CaptureMode
import so.cap.mobile.features.record.DialWords
import so.cap.mobile.features.record.RecorderVisualPhase
import so.cap.mobile.features.record.dialWords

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
        show(darkTheme = true) { latestCap = cap }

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
        assertNoMockArtwork("recorder-library")
    }

    @Test
    fun aCameraBubbleWithoutFramesNeverDrawsAFace() {
        show(darkTheme = true) { mode = CaptureMode.STUDIO }

        compose
            .onNode(hasTestTag("recorder-camera"))
            .assertIsDisplayed()
            .assert(hasContentDescription("Your camera in the recording"))
        assertNoMockArtwork("recorder-camera")
    }

    @Test
    fun aRecordingNothingElseShowsSaysHowToStopIt() {
        var alone by mutableStateOf(true)
        lateinit var words: DialWords
        compose.setContent {
            words =
                dialWords(
                    RecorderVisualPhase.Live,
                    CaptureMode.INSTANT,
                    straightAway = false,
                    nearLimit = false,
                    videoOnly = false,
                    preparing = false,
                    onlyHere = alone,
                )
        }
        compose.runOnIdle { assertEquals("Come back to Cap to stop", words.caption) }
        alone = false
        compose.runOnIdle { assertEquals("Recording", words.caption) }
    }

    @Test
    fun theBubbleMovesToAnyCornerWithoutDragging() {
        show(darkTheme = false) { mode = CaptureMode.STUDIO }
        val bubble = compose.onNode(hasTestTag("recorder-camera"))
        val node = bubble.fetchSemanticsNode()
        val before = node.boundsInRoot
        val actions = node.config[SemanticsActions.CustomActions]
        assertEquals(3, actions.size)
        compose.runOnIdle { actions.first { "top left" in it.label.lowercase() }.action() }
        val after = bubble.fetchSemanticsNode().boundsInRoot
        assertTrue(after.center.x < before.center.x)
        assertTrue(after.center.y < before.center.y)
    }

    @Test
    fun anUnavailableMicrophoneIsOffAndDisabledWhileLiveAndPaused() {
        show(darkTheme = true) {
            phase = RecorderVisualPhase.Live
            microphoneOn = null
        }
        val mic = compose.onNode(hasContentDescription("Microphone"))
        mic.performScrollTo().assertIsDisplayed().assertIsOff().assertIsNotEnabled()
        compose.runOnIdle { home.phase = RecorderVisualPhase.Paused }
        mic.assertIsOff().assertIsNotEnabled()
        compose.onNode(hasContentDescription("Mute microphone")).assertDoesNotExist()
    }

    @Test
    fun aWorkingMutedMicrophoneCanBeEnabledWhilePaused() {
        show(darkTheme = true) {
            phase = RecorderVisualPhase.Paused
            microphoneOn = false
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
        show(darkTheme = false) {
            phase = live
            fromCamera = true
        }
        val mic = compose.onNode(hasContentDescription("Microphone"))
        val mute = compose.onNode(hasContentDescription("Mute microphone"))
        mute.assertIsOn().assertIsEnabled()
        compose.runOnIdle { home.microphoneOn = null }
        for (step in listOf(live, RecorderVisualPhase.Paused, live)) {
            compose.runOnIdle { home.phase = step }
            mic.assertIsDisplayed()
                .assertIsOff()
                .assertIsNotEnabled()
                .assert(SemanticsMatcher.expectValue(SemanticsProperties.Role, Role.Switch))
                .assert(videoOnlyState)
            compose.onNode(hasText(VIDEO_ONLY), useUnmergedTree = true).assertIsDisplayed()
            mute.assertDoesNotExist()
        }
        compose.runOnIdle { home.phase = RecorderVisualPhase.Idle }
        assertNoVideoOnlyStatus()
        compose.runOnIdle {
            home.phase = live
            home.microphoneOn = false
        }
        mic.assertIsOff().assertIsEnabled()
        assertNoVideoOnlyStatus()
        compose.runOnIdle { home.phase = RecorderVisualPhase.Paused }
        mic.assertIsOff().assertIsEnabled()
        assertNoVideoOnlyStatus()
        compose.runOnIdle { home.microphoneOn = true }
        mute.assertIsOn().assertIsEnabled()
        assertNoVideoOnlyStatus()
    }

    @Test
    fun aDisabledMicrophoneDoesNotClaimScreenOrStudioPlaybackIsSilent() {
        show(darkTheme = true) {
            phase = RecorderVisualPhase.Live
            microphoneOn = null
        }
        for (source in listOf(CaptureMode.INSTANT, CaptureMode.STUDIO)) {
            compose.runOnIdle { home.mode = source }
            compose.onNode(hasContentDescription("Microphone")).assertIsOff().assertIsNotEnabled()
            assertNoVideoOnlyStatus()
        }
    }

    @Test
    fun cameraVideoOnlyWrapsAtLargeTypeWithoutDimmingOrCoveringTheActions() {
        show(darkTheme = true, width = 320, height = 600, fontScale = 2f) {
            phase = RecorderVisualPhase.Live
            fromCamera = true
            microphoneOn = null
        }
        val text = compose.onNode(hasText(VIDEO_ONLY), useUnmergedTree = true)
        text.assertIsDisplayed()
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
        val mic =
            compose
                .onNode(hasContentDescription("Microphone"))
                .performScrollTo()
                .fetchSemanticsNode()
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
        show(darkTheme)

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
        // The edges of letters pass through any grey, so artwork is a block of one colour.
        for (x in 0 until pixels.width - BLOCK) {
            for (y in 0 until pixels.height - BLOCK) {
                mock.forEach { colour ->
                    assertFalse(
                        "$tag draws mock artwork $colour at $x,$y",
                        pixels[x, y].isNear(colour) && pixels[x + BLOCK, y + BLOCK].isNear(colour),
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

    private val home = RecorderHomeSample()

    private fun show(
        darkTheme: Boolean,
        width: Int = 412,
        height: Int = 915,
        fontScale: Float = 1f,
        prepare: RecorderHomeSample.() -> Unit = {},
    ) {
        home.prepare()
        compose.setContent {
            val density = LocalDensity.current
            CompositionLocalProvider(LocalDensity provides Density(density.density, fontScale)) {
                CapTheme(darkTheme = darkTheme) {
                    Box(Modifier.requiredWidth(width.dp).requiredHeight(height.dp)) {
                        home.Content()
                    }
                }
            }
        }
        compose.waitForIdle()
    }

    private companion object {
        const val BLOCK = 6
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
