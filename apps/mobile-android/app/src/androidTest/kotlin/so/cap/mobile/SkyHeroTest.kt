package so.cap.mobile

import android.graphics.Bitmap
import android.graphics.Color
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.width
import androidx.compose.material3.MaterialTheme
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.test.captureToImage
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.unit.dp
import kotlin.math.abs
import kotlin.math.roundToInt
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.features.auth.SignInHero

class SkyHeroTest {
    @get:Rule(order = FreshAppState.OUTERMOST) val fresh = FreshAppState()
    @get:Rule val compose = createAndroidComposeRule<DesignSystemTestActivity>()

    @Test
    fun theSkyHeroStaysInsideItsBoundsWithoutHardEdgesInBothThemes() {
        var dark by mutableStateOf(false)
        var background = 0
        compose.setContent {
            CapTheme(darkTheme = dark) {
                background = MaterialTheme.colorScheme.background.toArgb()
                Column(
                    Modifier.testTag("page")
                        .width(412.dp)
                        .background(MaterialTheme.colorScheme.background)
                ) {
                    SignInHero(Modifier.fillMaxWidth().height(HERO_HEIGHT.dp))
                    Box(Modifier.fillMaxWidth().height(BELOW_HEIGHT.dp))
                }
            }
        }
        listOf(false, true).forEach { theme ->
            dark = theme
            compose.waitForIdle()
            val page = compose.onNodeWithTag("page").captureToImage().asAndroidBitmap()
            val label = if (dark) "dark" else "light"
            val heroBottom = (page.height * HERO_HEIGHT / (HERO_HEIGHT + BELOW_HEIGHT))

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
            val edge = longestVerticalEdge(page, (heroBottom * 0.55f).roundToInt(), heroBottom)
            assertTrue("$label: a hard vertical edge $edge rows tall", edge <= MAX_EDGE_ROWS)
        }
    }

    private fun longestVerticalEdge(bitmap: Bitmap, fromY: Int, toY: Int): Int {
        var longest = 0
        for (x in EDGE_MARGIN until bitmap.width - EDGE_MARGIN) {
            var rows = 0
            for (y in fromY until toY) {
                val step = distance(bitmap.getPixel(x - REACH, y), bitmap.getPixel(x + REACH, y))
                rows = if (step > MAX_STEP) rows + 1 else 0
                longest = maxOf(longest, rows)
            }
        }
        return longest
    }

    private fun distance(first: Int, second: Int): Int =
        maxOf(
            abs(Color.red(first) - Color.red(second)),
            abs(Color.green(first) - Color.green(second)),
            abs(Color.blue(first) - Color.blue(second)),
        )

    private companion object {
        const val HERO_HEIGHT = 610
        const val BELOW_HEIGHT = 120
        const val TOLERANCE = 6
        const val REACH = 3
        const val MAX_STEP = 32
        const val MAX_EDGE_ROWS = 24
        const val EDGE_MARGIN = 32
    }
}
