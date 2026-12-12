package so.cap.mobile

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.requiredHeight
import androidx.compose.foundation.layout.requiredWidth
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.toPixelMap
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.assert
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.captureToImage
import androidx.compose.ui.test.hasAnyAncestor
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.unit.dp
import java.time.Instant
import kotlin.math.abs
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import so.cap.kit.CapSummary
import so.cap.mobile.designsystem.CapTheme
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
    private fun Home(latestCap: CapSummary?, saved: Boolean) {
        RecorderHome(
            modes =
                listOf(
                    RecorderDialMode("INSTANT", "Instant Mode", "Instant"),
                    RecorderDialMode("STUDIO", "Studio Mode", "Studio"),
                    RecorderDialMode("SCREENSHOT", "Screenshot Mode", "Screenshot"),
                ),
            mode = "STUDIO",
            onMode = {},
            phase = if (saved) RecorderVisualPhase.Saved else RecorderVisualPhase.Idle,
            readout = "0:00",
            caption = "Screen, camera and voice on separate tracks. Edit before anything uploads.",
            clock = "0:00",
            microphoneOn = true,
            cameraOn = true,
            cameraVisible = true,
            cameraInteractive = true,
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
