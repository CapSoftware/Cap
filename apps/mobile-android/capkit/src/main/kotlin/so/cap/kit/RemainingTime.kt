package so.cap.kit

import kotlin.math.abs
import kotlin.math.exp
import kotlin.math.max

/**
 * How long a piece of work still takes. The answer counts down with the clock, and only moves
 * otherwise when the work has clearly become faster or slower.
 */
class RemainingTime {
    private var started: Pair<Double, Double>? = null
    private var last = 0.0 to 0.0
    private var speed = 0.0
    private var end: Double? = null

    /** Seconds left at [elapsed] seconds with [fraction] done, or null while it is too early. */
    fun at(elapsed: Double, fraction: Double): Double? {
        val first = started
        if (first == null) {
            if (fraction > 0) {
                started = elapsed to fraction
                last = elapsed to fraction
            }
            return null
        }
        val passed = elapsed - last.first
        if (passed > 0) {
            // The plain average at first, then one that slowly forgets how it began.
            val fresh = max(passed / (elapsed - first.first), 1 - exp(-passed / MEMORY))
            speed += ((fraction - last.second) / passed - speed) * fresh
            last = elapsed to fraction
        }
        if (elapsed - first.first < SETTLED || fraction - first.second < LEARNT || speed <= 0)
            return null
        val expected = elapsed + (1 - fraction) / speed
        val shown = end
        if (shown == null || abs(expected - shown) > max(SLACK, (expected - elapsed) * DRIFT))
            end = expected
        return max(0.0, checkNotNull(end) - elapsed)
    }

    private companion object {
        const val MEMORY = 8.0
        const val SETTLED = 1.5
        const val LEARNT = 0.01
        const val SLACK = 3.0
        const val DRIFT = 0.2
    }
}
