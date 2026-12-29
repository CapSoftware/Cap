package so.cap.mobile

import android.graphics.Bitmap
import android.graphics.Color
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.captureToImage
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.dp
import androidx.core.graphics.ColorUtils
import kotlin.math.abs
import kotlin.math.roundToInt
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import so.cap.mobile.app.FirstRunPreferences
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.features.auth.FirstRunScreen
import so.cap.mobile.features.auth.SignInHero

class SkyHeroTest {
    @get:Rule(order = FreshAppState.OUTERMOST) val fresh = FreshAppState()
    @get:Rule val compose = createAndroidComposeRule<DesignSystemTestActivity>()

    private val sample =
        hasContentDescription("Example recording of the word Bloom selected in a design.")
    private val comment = "0:08  Could the B move to the right?"

    @Test
    fun theSkyHeroStaysInsideItsBoundsWithoutHardEdgesInBothThemes() {
        var dark by mutableStateOf(false)
        var background = 0
        compose.setContent {
            CapTheme(darkTheme = dark) {
                background = CapTheme.colors.canvas.toArgb()
                Column(
                    Modifier.testTag("page")
                        .width(352.dp)
                        .background(CapTheme.colors.canvas)
                        .padding(horizontal = 16.dp)
                ) {
                    SignInHero(Modifier.fillMaxWidth().testTag("hero"))
                    Box(Modifier.fillMaxWidth().height(48.dp))
                }
            }
        }
        listOf(false, true).forEach { theme ->
            dark = theme
            compose.waitForIdle()
            val parent = compose.onNodeWithTag("page")
            val bounds = parent.fetchSemanticsNode().boundsInRoot
            val hero = compose.onNodeWithTag("hero").fetchSemanticsNode().boundsInRoot
            val page = parent.captureToImage().asAndroidBitmap()
            val label = if (dark) "dark" else "light"
            val heroBottom = (hero.bottom - bounds.top).roundToInt()
            assertTrue("$label: the page clipped the hero", heroBottom + 2 < page.height)
            val left = (hero.left - bounds.left).roundToInt()
            val right = (hero.right - bounds.left).roundToInt()
            for (y in 0 until heroBottom step 3) {
                for (x in listOf(left - 2, right + 2)) {
                    assertTrue(
                        "$label: a hard edge outside the hero at ($x, $y)",
                        distance(page.getPixel(x, y), background) <= TOLERANCE,
                    )
                }
            }

            for (y in heroBottom + 2 until page.height step 3) {
                for (x in 0 until page.width step 3) {
                    assertTrue(
                        "$label: the hero drew at ($x, $y) below itself",
                        distance(page.getPixel(x, y), background) <= TOLERANCE,
                    )
                }
            }
            for (x in 0 until page.width step 3) {
                assertTrue(
                    "$label: the hero does not end in the page colour at x $x",
                    distance(page.getPixel(x, heroBottom - 2), background) <= TOLERANCE,
                )
            }
            val image =
                compose.onNode(sample).assertIsDisplayed().captureToImage().asAndroidBitmap()
            for (x in listOf(2, image.width - 3)) {
                for (y in listOf(2, image.height - 3)) {
                    assertTrue(
                        "$label: square player corner at ($x, $y)",
                        distance(image.getPixel(x, y), background) <= TOLERANCE,
                    )
                }
            }
            assertArtwork(image, label)
            val caption = compose.onNode(hasText(comment)).assertIsDisplayed()
            assertInk(caption.captureToImage().asAndroidBitmap(), background, "$label: comment")
        }
    }

    private fun assertArtwork(image: Bitmap, label: String) {
        val viewer = image.getPixel(image.width * 3 / 4, image.height / 8)
        var petals = 0
        var letters = 0
        var marker = 0
        for (y in 0 until 248) {
            for (x in 0 until 372) {
                val pixel = image.getPixel(x * image.width / 372, y * image.height / 248)
                when {
                    x in 8..127 &&
                        y in 15..190 &&
                        Color.blue(pixel) > 155 &&
                        Color.blue(pixel) - Color.red(pixel) > 50 -> petals++
                    x in 151..345 &&
                        y in 65..140 &&
                        distance(pixel, Color.WHITE) < 30 &&
                        ColorUtils.calculateContrast(pixel, viewer) >= 4.5 -> letters++
                    x in 133..147 &&
                        y in 208..243 &&
                        Color.red(pixel) > 200 &&
                        Color.green(pixel) < 110 -> marker++
                }
            }
        }
        assertTrue("$label: bloom petals missing ($petals)", petals > 3000)
        assertTrue("$label: white lettering missing or low contrast ($letters)", letters > 1000)
        assertTrue("$label: playhead missing ($marker)", marker > 80)
    }

    @Test
    fun theLockupIsLegibleAndEntryCopyWrapsAtDoubleTextSize() {
        var dark by mutableStateOf(false)
        var showSetup by mutableStateOf(true)
        var background = 0
        val firstRun = FirstRunPreferences(compose.activity)
        compose.setContent {
            val density = LocalDensity.current
            CompositionLocalProvider(
                LocalDensity provides Density(density.density, fontScale = 2f)
            ) {
                CapTheme(darkTheme = dark) {
                    background = CapTheme.colors.canvas.toArgb()
                    Box(Modifier.width(320.dp).background(CapTheme.colors.canvas)) {
                        if (showSetup) FirstRunScreen(firstRun) {} else SignInHero()
                    }
                }
            }
        }
        for (theme in listOf(false, true)) {
            dark = theme
            showSetup = true
            val logo =
                compose.onNode(hasContentDescription("Cap")).performScrollTo().assertIsDisplayed()
            assertInk(
                logo.captureToImage().asAndroidBitmap(),
                background,
                "Cap lockup, dark=$theme",
            )
            for (label in
                listOf(
                    "Choose what to allow.",
                    "You can change these later in Settings.",
                    "Microphone",
                    "Recording and upload alerts.",
                    "Screen capture",
                    "Each time",
                    "Continue",
                    "Not now",
                )) {
                assertReadable(label)
            }
            compose.onNode(hasText("Not now")).assertIsEnabled()
            showSetup = false
            compose.onNode(sample).assertIsDisplayed()
            assertReadable(comment, scroll = false)
        }
    }

    private fun assertReadable(text: String, scroll: Boolean = true) {
        val item = compose.onNode(hasText(text), useUnmergedTree = true)
        if (scroll) item.performScrollTo()
        val node = item.assertIsDisplayed().fetchSemanticsNode()
        assertTrue("$text is cut off", abs(node.size.height - node.boundsInRoot.height) <= 1f)
        assertTrue("$text is too wide", abs(node.size.width - node.boundsInRoot.width) <= 1f)
        val layouts = mutableListOf<TextLayoutResult>()
        node.config[SemanticsActions.GetTextLayoutResult].action?.invoke(layouts)
        val layout = layouts.single()
        assertFalse("$text lost lines", layout.didOverflowHeight)
        assertFalse("$text was truncated", (0 until layout.lineCount).any(layout::isLineEllipsized))
    }

    private fun assertInk(image: Bitmap, background: Int, label: String) {
        var ink = 0
        var sampled = 0
        for (y in 0 until image.height step 2) {
            for (x in 0 until image.width step 2) {
                sampled++
                if (ColorUtils.calculateContrast(image.getPixel(x, y), background) >= 4.5) ink++
            }
        }
        assertTrue("$label: only $ink of $sampled pixels are legible", ink > sampled / 30)
    }

    private fun distance(first: Int, second: Int): Int =
        maxOf(
            abs(Color.red(first) - Color.red(second)),
            abs(Color.green(first) - Color.green(second)),
            abs(Color.blue(first) - Color.blue(second)),
        )

    private companion object {
        const val TOLERANCE = 6
    }
}
