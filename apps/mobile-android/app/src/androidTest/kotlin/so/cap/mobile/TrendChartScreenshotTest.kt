package so.cap.mobile

import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.PixelMap
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.graphics.toPixelMap
import androidx.compose.ui.test.captureToImage
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.unit.dp
import androidx.test.ext.junit.runners.AndroidJUnit4
import kotlin.math.abs
import kotlin.math.roundToInt
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import so.cap.mobile.designsystem.LightCapColors

@RunWith(AndroidJUnit4::class)
class TrendChartScreenshotTest {
    @get:Rule(order = FreshAppState.OUTERMOST) val fresh = FreshAppState()
    @get:Rule val compose = createAndroidComposeRule<DesignSystemTestActivity>()

    private val many = IntArray(31) { it * 37 % 23 + it }
    private val trend by lazy { TrendOnScreen(compose, dailyViews(*many)) }

    private fun picture(): PixelMap {
        compose.waitForIdle()
        return trend.chart.performScrollTo().captureToImage().toPixelMap()
    }

    private fun PixelMap.rows(x: Float, color: Int) =
        (0 until height).filter { y -> this[x.roundToInt(), y].toArgb() == color }

    private fun PixelMap.assertTheLineGoesThroughEveryValue() {
        val action = LightCapColors.action.toArgb()
        val scene = trend.scene
        with(compose.density) {
            val top = 26.dp.toPx()
            val bottom = height - checkNotNull(trend.state.frame).footer - 2.dp.toPx()
            for (day in scene.trend.points.indices) {
                val expected = bottom - (bottom - top) * scene.heights[day]
                val rows = rows(trend.x(day, width), action)
                assertTrue(
                    "day $day should be drawn at y=$expected, found $rows",
                    rows.any { abs(it + 0.5f - expected) <= 2.5.dp.toPx() },
                )
            }
        }
    }

    @Test
    fun theLineGoesThroughEveryValueInAnyNumberOfDays() {
        trend.show()
        picture().assertTheLineGoesThroughEveryValue()

        for (views in listOf(intArrayOf(12), IntArray(8), intArrayOf(0, 0, 0, 1, 0, 0, 0))) {
            compose.runOnIdle { trend.scene = dailyViews(*views) }
            picture().assertTheLineGoesThroughEveryValue()
        }

        compose.runOnIdle { trend.scene = dailyViews() }
        val empty = picture()
        val action = LightCapColors.action.toArgb()
        for (x in 0 until empty.width) {
            assertEquals("x=$x", emptyList<Int>(), empty.rows(x.toFloat(), action))
        }
    }

    @Test
    fun theOnlyRedOnTheChartIsTheHandYouHold() {
        trend.show()
        val hand = LightCapColors.playhead.toArgb()
        fun PixelMap.red() = (0 until width).filter { rows(it.toFloat(), hand).isNotEmpty() }
        assertEquals(emptyList<Int>(), picture().red())

        trend.chart.performTouchInput {
            down(Offset(trend.x(12, width), centerY))
            up()
        }

        val held = picture()
        val red = held.red()
        assertEquals(trend.x(12, held.width), (red.first() + red.last() + 1) / 2f, 1.5f)
    }

    @Test
    fun theHandAndTheNumberComeAndGoInTheSameFrame() {
        trend.show()
        val hand = LightCapColors.playhead.toArgb()
        val number = compose.onNode(hasContentDescription("days", substring = true))
        fun whole() =
            number.captureToImage().toPixelMap().let { picture ->
                IntArray(picture.width * picture.height) {
                    picture[it % picture.width, it / picture.width].toArgb()
                }
            }
        fun isHandDown() =
            shot().let { shot ->
                (0 until shot.width).any { shot.rows(it.toFloat(), hand).isNotEmpty() }
            }
        val total = whole()

        compose.mainClock.autoAdvance = false
        for (step in listOf(12, -1, 20, -1)) {
            compose.runOnUiThread {
                if (step < 0) trend.state.release() else trend.state.hold(step)
            }
            repeat(3) {
                compose.mainClock.advanceTimeByFrame()
                assertEquals("frame $it of $step", step >= 0, isHandDown())
                assertEquals("frame $it of $step", step < 0, total.contentEquals(whole()))
            }
        }
    }

    @Test
    fun onlyTheLineMovesWhenTheDaysStayTheSameAndTheScaleIsNeverAnOddNumber() {
        val other = dailyViews(*IntArray(31) { it * 11 % 7 + 400 })
        trend.scales = listOf(trend.scene.axis, other.axis)
        trend.show()
        val before = picture()
        val dates = datesOf(before)

        compose.mainClock.autoAdvance = false
        compose.runOnUiThread { trend.scene = other }
        val scales = buildList {
            repeat(FRAMES) {
                compose.mainClock.advanceTimeByFrame()
                val shot = shot()
                assertTrue("frame $it", dates.contentEquals(datesOf(shot)))
                add(scaleOf(shot))
            }
        }
        compose.mainClock.autoAdvance = true
        val after = scaleOf(picture())

        val either = scaleOf(before) + after
        scales.forEachIndexed { frame, ink ->
            assertEquals("frame $frame", emptySet<Int>(), ink - either)
        }
        assertTrue(scales.first() == scaleOf(before) && after != scaleOf(before))
    }

    private fun scaleOf(picture: PixelMap): Set<Int> {
        val canvas = LightCapColors.canvas.toArgb()
        val gutter = checkNotNull(trend.state.frame).gutter.roundToInt() - 1
        val from = picture.width - gutter
        val rows = picture.height - checkNotNull(trend.state.frame).footer.roundToInt() - 8
        return (0 until rows * gutter)
            .filter { picture[from + it % gutter, it / gutter].toArgb() != canvas }
            .toSet()
    }

    private fun shot() = trend.chart.captureToImage().toPixelMap()

    private fun datesOf(picture: PixelMap): IntArray {
        val footer = checkNotNull(trend.state.frame).footer.roundToInt()
        val from = picture.height - footer
        return IntArray(picture.width * footer) {
            picture[it % picture.width, from + it / picture.width].toArgb()
        }
    }

    private companion object {
        const val FRAMES = 12
    }
}
