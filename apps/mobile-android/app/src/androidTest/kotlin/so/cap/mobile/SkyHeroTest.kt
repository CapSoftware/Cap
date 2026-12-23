package so.cap.mobile

import android.graphics.Bitmap
import android.graphics.Color
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.captureToImage
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.dp
import kotlin.math.abs
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.features.auth.HeroPicture
import so.cap.mobile.features.auth.HeroScene

class SkyHeroTest {
    @get:Rule(order = FreshAppState.OUTERMOST) val fresh = FreshAppState()
    @get:Rule val compose = createAndroidComposeRule<DesignSystemTestActivity>()

    private var dark by mutableStateOf(false)
    private var fontScale by mutableStateOf(1f)
    private var scene by mutableStateOf(HeroScene.at(0f))
    private var background = 0
    private var link = 0
    private var hand = 0

    private fun show() {
        compose.setContent {
            CompositionLocalProvider(
                LocalDensity provides Density(LocalDensity.current.density, fontScale)
            ) {
                CapTheme(darkTheme = dark) {
                    background = CapTheme.colors.canvas.toArgb()
                    link = CapTheme.colors.link.toArgb()
                    hand = CapTheme.colors.playhead.toArgb()
                    Box(
                        Modifier.testTag("page")
                            .background(CapTheme.colors.canvas)
                            .padding(MARGIN.dp)
                    ) {
                        HeroPicture({ scene }, Modifier.size(SIDE.dp))
                    }
                }
            }
        }
    }

    private fun page(): Bitmap {
        compose.waitForIdle()
        return compose.onNodeWithTag("page").captureToImage().asAndroidBitmap()
    }

    @Test
    fun onlyTheDialsShadowLeavesThePictureInBothThemes() {
        show()
        for (theme in listOf(false, true)) {
            dark = theme
            for (step in 0..HeroScene.DURATION.toInt()) {
                scene = HeroScene.at(step.toFloat())
                val page = page()
                val margin = page.width * MARGIN / (SIDE + MARGIN * 2) / 2
                for (along in 0 until page.width step 3) {
                    for ((x, y) in
                        listOf(
                            along to margin,
                            along to page.height - margin,
                            margin to along,
                            page.width - margin to along,
                        )) {
                        assertTrue(
                            "dark=$theme, second $step drew outside itself at ($x, $y)",
                            distance(page.getPixel(x, y), background) <=
                                if (theme) TOLERANCE else SHADOW,
                        )
                    }
                }
            }
        }
    }

    @Test
    fun theHandAndTheLinkShowInBothThemesAndWithoutMotion() {
        show()
        for (theme in listOf(false, true)) {
            dark = theme
            scene = HeroScene.at(0f)
            assertTrue("dark=$theme: no hand", page().count(hand) > 60)
            assertEquals("dark=$theme: a link before the recording", 0, page().count(link))
            for (moment in listOf(HeroScene.at(HeroScene.DURATION), HeroScene.Still)) {
                scene = moment
                val page = page()
                assertTrue("dark=$theme: no hand at rest", page.count(hand) > 60)
                assertTrue("dark=$theme: no link at rest", page.count(link) > 400)
            }
        }
    }

    @Test
    fun largerTextLeavesThePictureAsItIsAndItIsDescribed() {
        show()
        scene = HeroScene.at(HeroScene.DURATION)
        val before = page()

        fontScale = 2f

        assertTrue(before.sameAs(page()))
        compose
            .onNode(
                hasContentDescription(
                    "A 20-second recording becomes a link, and a reply arrives at 8 seconds."
                )
            )
            .assertIsDisplayed()
    }

    private fun Bitmap.count(color: Int): Int =
        (0 until height step 2).sumOf { y ->
            (0 until width step 2).count { x -> distance(getPixel(x, y), color) <= TOLERANCE }
        }

    private fun distance(first: Int, second: Int): Int =
        maxOf(
            abs(Color.red(first) - Color.red(second)),
            abs(Color.green(first) - Color.green(second)),
            abs(Color.blue(first) - Color.blue(second)),
        )

    private companion object {
        const val SIDE = 320
        const val MARGIN = 12
        const val TOLERANCE = 8
        const val SHADOW = 24
    }
}
