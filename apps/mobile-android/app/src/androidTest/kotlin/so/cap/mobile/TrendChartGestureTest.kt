package so.cap.mobile

import androidx.compose.runtime.Recomposer
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.performSemanticsAction
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.test.pinch
import androidx.compose.ui.test.swipeUp
import androidx.test.ext.junit.runners.AndroidJUnit4
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import so.cap.mobile.features.analytics.HandCue

@RunWith(AndroidJUnit4::class)
class TrendChartGestureTest {
    @get:Rule(order = FreshAppState.OUTERMOST) val fresh = FreshAppState()
    @get:Rule val compose = createAndroidComposeRule<DesignSystemTestActivity>()

    private val days = IntArray(31) { it * 37 % 23 + it }
    private val trend by lazy { TrendOnScreen(compose, dailyViews(*days)) }

    private fun recompositions() = Recomposer.runningRecomposers.value.sumOf { it.changeCount }

    @Test
    fun theHandFollowsTheFingerPointByPointWithoutRecomposing() {
        trend.show()
        trend.chart.performScrollTo()
        compose.waitForIdle()
        val quiet = recompositions()
        val visited = mutableListOf<Int>()

        trend.chart.performTouchInput { down(Offset(trend.x(0, width), centerY)) }
        trend.chart.performTouchInput { moveBy(Offset(viewConfiguration.touchSlop + 1f, 0f)) }
        for (day in days.indices) {
            trend.chart.performTouchInput { moveTo(Offset(trend.x(day, width), centerY)) }
            visited += compose.runOnIdle { trend.state.held }
            assertEquals(trend.scene.positions[day], trend.state.hand, 1e-3f)
        }

        assertEquals(days.indices.toList(), visited)
        assertEquals("recompositions during the scrub", quiet, recompositions())
        assertTrue(trend.cues.size >= days.size && trend.cues.all { it == HandCue.Step })

        trend.chart.performTouchInput { up() }
        assertEquals(-1, compose.runOnIdle { trend.state.held })
        assertEquals("recompositions after letting go", quiet, recompositions())

        compose.runOnIdle { trend.scene = dailyViews(1, 2, 3) }
        compose.waitForIdle()
        assertTrue("the counter sees a real recomposition", recompositions() > quiet)
    }

    @Test
    fun aTapKeepsTheHandAndASecondTapPutsItAway() {
        trend.show()
        trend.chart.performScrollTo()

        repeat(2) { round ->
            trend.chart.performTouchInput {
                down(Offset(trend.x(12, width), centerY))
                up()
            }
            assertEquals(if (round == 0) 12 else -1, compose.runOnIdle { trend.state.held })
        }
    }

    @Test
    fun aVerticalSwipeThatStartsOnTheChartScrollsThePage() {
        trend.show()
        trend.chart.performScrollTo()
        val before = trend.chart.fetchSemanticsNode().positionInRoot.y

        trend.chart.performTouchInput { swipeUp() }
        compose.waitForIdle()

        val after = trend.chart.fetchSemanticsNode().positionInRoot.y
        assertTrue("the page scrolled from $before to $after", after < before)
        assertEquals(-1, trend.state.held)
        assertEquals(emptyList<HandCue>(), trend.cues)
    }

    @Test
    fun aPinchChangesTheRangeOncePerGesture() {
        trend.show()
        trend.chart.performScrollTo()
        fun pinch(from: Float, to: Float) =
            trend.chart.performTouchInput {
                pinch(
                    center - Offset(from, 0f),
                    center - Offset(to, 0f),
                    center + Offset(from, 0f),
                    center + Offset(to, 0f),
                )
            }

        pinch(from = 60f, to = 240f)
        assertEquals(listOf(-1), compose.runOnIdle { trend.zooms.toList() })

        pinch(from = 240f, to = 60f)
        assertEquals(listOf(-1, 1), compose.runOnIdle { trend.zooms.toList() })
        assertEquals(-1, trend.state.held)
        assertEquals(1f, trend.state.zoom, 0.001f)
    }

    @Test
    fun aScreenReaderStepsThroughTheDays() {
        trend.show()
        trend.chart.performScrollTo()
        fun reading() =
            trend.chart.fetchSemanticsNode().config[SemanticsProperties.StateDescription]
        assertEquals("The month so far", reading())

        trend.chart.performSemanticsAction(SemanticsActions.SetProgress) { it(29f) }

        assertEquals(29, compose.runOnIdle { trend.state.held })
        val spoken = reading()
        assertTrue(spoken, spoken.startsWith("${days[29]} views on Monday"))
        val range =
            trend.chart.fetchSemanticsNode().config[SemanticsProperties.ProgressBarRangeInfo]
        assertEquals(29f, range.current, 0f)
        assertEquals(29, range.steps)
    }
}
