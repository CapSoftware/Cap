package so.cap.kit

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class SpringsTest {
    private val specs =
        listOf(SpringSpec.SNAPPY, SpringSpec.SMOOTH, SpringSpec.THROWN, SpringSpec.STILL)

    private fun run(spring: SpringValue, frame: Double, seconds: Double): List<Double> {
        val seen = ArrayList<Double>()
        repeat((seconds / frame).toInt()) {
            spring.step(frame)
            seen += spring.value
        }
        return seen
    }

    @Test
    fun everySpringComesToRestOnItsTarget() {
        for (spec in specs) {
            val spring = SpringValue(0.0, spec)
            spring.springTo(600.0)
            run(spring, 1 / 60.0, 1.2)
            assertTrue("$spec", spring.settled)
            assertEquals(600.0, spring.value, 0.0)
        }
    }

    @Test
    fun theFrameRateDoesNotChangeThePath() {
        for (spec in specs) {
            val slow = SpringValue(0.0, spec, rest = 1e-9)
            val fast = SpringValue(0.0, spec, rest = 1e-9)
            slow.springTo(300.0, 1_200.0)
            fast.springTo(300.0, 1_200.0)
            run(slow, 1 / 60.0, 0.1)
            run(fast, 1 / 120.0, 0.1)
            assertEquals(slow.value, fast.value, 1e-6)
            assertEquals(slow.velocity, fast.velocity, 1e-6)
        }
    }

    @Test
    fun aThrowKeepsTheSpeedTheFingerHad() {
        val spring = SpringValue(500.0, SpringSpec.THROWN)
        spring.springTo(500.0, -2_000.0)
        spring.step(1 / 240.0)
        assertTrue(spring.value < 500.0 - 6.0)
        run(spring, 1 / 60.0, 1.5)
        assertEquals(500.0, spring.value, 0.0)
    }

    @Test
    fun aStillSpringNeverPassesItsTarget() {
        val spring = SpringValue(0.0, SpringSpec.STILL)
        spring.springTo(100.0)
        assertTrue(run(spring, 1 / 120.0, 1.0).all { it <= 100.0 })
    }

    @Test
    fun catchingASpringMidwayCarriesOnFromWhereItIs() {
        val spring = SpringValue(0.0, SpringSpec.SMOOTH)
        spring.springTo(400.0)
        run(spring, 1 / 60.0, 0.05)
        val caught = spring.value
        val speed = spring.velocity
        spring.springTo(0.0)
        assertEquals(caught, spring.value, 0.0)
        assertEquals(speed, spring.velocity, 0.0)
    }
}
