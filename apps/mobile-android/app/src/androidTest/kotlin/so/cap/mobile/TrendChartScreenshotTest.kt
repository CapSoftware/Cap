package so.cap.mobile

import android.content.Intent
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.graphics.toPixelMap
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.captureToImage
import androidx.compose.ui.test.hasAnyAncestor
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.compose.ui.test.performScrollTo
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import so.cap.mobile.designsystem.LightColorScheme

@RunWith(AndroidJUnit4::class)
class TrendChartScreenshotTest {
    @get:Rule(order = FreshAppState.OUTERMOST) val fresh = FreshAppState()
    @get:Rule val compose = createEmptyComposeRule()

    private class Drawn(val width: Int, val height: Int, val accent: List<Pair<Int, Int>>)

    private fun chart(sample: String) =
        compose.onNode(
            hasContentDescription("Views over time") and hasAnyAncestor(hasTestTag(sample))
        )

    private fun drawn(sample: String): Drawn {
        val image = chart(sample).performScrollTo().assertIsDisplayed().captureToImage()
        val pixels = image.toPixelMap()
        val accent = LightColorScheme.primary.toArgb()
        val hits =
            (0 until pixels.width).flatMap { x ->
                (0 until pixels.height).mapNotNull { y ->
                    (x to y).takeIf { pixels[x, y].toArgb() == accent }
                }
            }
        return Drawn(pixels.width, pixels.height, hits)
    }

    @Test
    fun theChartIsDrawnForNoPointsOnePointAndManyPoints() {
        val intent =
            Intent(ApplicationProvider.getApplicationContext(), GalleryActivity::class.java)
                .putExtra(GalleryActivity.EXTRA_SECTION, GallerySection.Charts.name)
                .putExtra(GalleryActivity.EXTRA_THEME, "light")
        ActivityScenario.launch<GalleryActivity>(intent).use {
            compose
                .onNode(
                    hasText("No activity in this period.") and
                        hasAnyAncestor(hasTestTag("chart-empty"))
                )
                .assertIsDisplayed()
            chart("chart-empty").assertDoesNotExist()

            val one = drawn("chart-one")
            assertTrue("one point is drawn as a dot", one.accent.isNotEmpty())
            val dotXs = one.accent.map { it.first }
            assertTrue("the dot is small", dotXs.max() - dotXs.min() < one.width / 10)
            assertTrue(
                "a single point sits in the middle of the plot",
                dotXs.average() > one.width * 0.4 && dotXs.average() < one.width * 0.6,
            )

            val many = drawn("chart-many")
            val lineXs = many.accent.map { it.first }
            assertTrue(
                "the line runs across the plot",
                lineXs.max() - lineXs.min() > many.width * 0.8,
            )
            val lineYs = many.accent.map { it.second }
            assertTrue("the line follows the values", lineYs.max() - lineYs.min() > many.height / 4)
        }
    }
}
