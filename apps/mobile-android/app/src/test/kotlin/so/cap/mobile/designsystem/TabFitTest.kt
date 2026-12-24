package so.cap.mobile.designsystem

import kotlin.math.ceil
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class TabFitTest {
    @Test
    fun tabsCloseUpThenShrinkALittleBeforeTheyScroll() {
        fun fit(total: Int) =
            TabFit.of(count = 4, room = 370, gap = 24, tightGap = 14) { size ->
                ceil(total * size).toInt()
            }

        assertEquals(24, fit(290).gap)
        assertEquals(1f, fit(320).size, 0f)
        assertTrue(fit(320).gap in 14..23)
        val large = fit(361)
        assertTrue(large.size in 0.86f..0.95f && !large.scrolls)
        assertTrue(361 * large.size + 3 * large.gap <= 370)
        assertTrue(fit(480).scrolls)
        assertEquals(1f, fit(480).size, 0f)
    }
}
