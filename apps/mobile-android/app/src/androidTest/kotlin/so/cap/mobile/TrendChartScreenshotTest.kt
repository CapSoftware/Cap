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
import androidx.compose.ui.unit.dp
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import kotlin.math.abs
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import so.cap.mobile.designsystem.LightCapColors

@RunWith(AndroidJUnit4::class)
class TrendChartScreenshotTest {
    @get:Rule(order = FreshAppState.OUTERMOST) val fresh = FreshAppState()
    @get:Rule val compose = createEmptyComposeRule()

    private fun chart(sample: String) =
        compose.onNode(
            hasContentDescription("Views over time") and hasAnyAncestor(hasTestTag(sample))
        )

    private fun assertBars(sample: String, views: List<Int>, axisTop: Int) {
        val image = chart(sample).performScrollTo().assertIsDisplayed().captureToImage()
        val pixels = image.toPixelMap()
        val action = LightCapColors.action.toArgb()
        val slot = pixels.width.toFloat() / views.size
        val barWidth = minOf(slot * 0.72f, with(compose.density) { 28.dp.toPx() })
        val rows = 0 until pixels.height
        for (x in 0 until pixels.width) {
            val day = x * views.size / pixels.width
            val distance = abs(x + 0.5f - (day + 0.5f) * slot)
            if (views[day] == 0 || distance > barWidth / 2 + 0.5f) {
                assertTrue(
                    "$sample: expected a gap at x=$x",
                    rows.none { y -> pixels[x, y].toArgb() == action },
                )
            } else if (distance <= maxOf(0.5f, barWidth / 4 - 0.5f)) {
                val top = pixels.height * (1f - views[day].toFloat() / axisTop)
                assertNull(
                    "$sample: day $day at x=$x should fill from y=$top to the baseline; wrong row",
                    rows.firstOrNull { y ->
                        val filled = pixels[x, y].toArgb() == action
                        abs(y + 0.5f - top) > 1f && filled != (y >= top)
                    },
                )
            }
        }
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

            assertBars("chart-one", listOf(12), axisTop = 15)
            assertBars("chart-many", List(30) { it * 37 % 23 + it }, axisTop = 60)
        }
    }
}
