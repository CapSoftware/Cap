package so.cap.mobile

import android.content.Intent
import androidx.compose.ui.test.hasAnyAncestor
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.test.swipeDown
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith

@RunWith(AndroidJUnit4::class)
class TrendChartGestureTest {
    @get:Rule(order = FreshAppState.OUTERMOST) val fresh = FreshAppState()
    @get:Rule val compose = createEmptyComposeRule()

    @Test
    fun aVerticalSwipeThatStartsOnTheChartScrollsThePage() {
        val intent =
            Intent(ApplicationProvider.getApplicationContext(), GalleryActivity::class.java)
                .putExtra(GalleryActivity.EXTRA_THEME, "light")
        ActivityScenario.launch<GalleryActivity>(intent).use {
            val chart =
                compose.onNode(
                    hasContentDescription("Views over time") and
                        hasAnyAncestor(hasTestTag("chart-many"))
                )
            chart.performScrollTo()
            val before = chart.fetchSemanticsNode().positionInRoot.y

            chart.performTouchInput { swipeDown() }
            compose.waitForIdle()

            val after = chart.fetchSemanticsNode().positionInRoot.y
            assertTrue("the page scrolled from $before to $after", after > before)
        }
    }
}
