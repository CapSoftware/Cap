package so.cap.kit

import kotlin.math.abs
import kotlin.math.max

/**
 * How long a piece of work still takes. The answer counts down with the clock, and only moves
 * otherwise when the work has clearly become faster or slower.
 */
class RemainingTime {
    private class Moment(val elapsed: Double, val fraction: Double)

    private var first: Moment? = null
    private val recent = ArrayDeque<Moment>()
    private var end: Double? = null

    /** Seconds left at [elapsed] seconds with [fraction] done, or null while it is too early. */
    fun at(elapsed: Double, fraction: Double): Double? {
        if (fraction <= 0) return null
        val now = Moment(elapsed, fraction)
        val began = first ?: now.also { first = it }
        recent += now
        // Looks back further the longer the work runs, so a short stall late on hardly counts.
        val window = max(SHORTEST, (elapsed - began.elapsed) * SHARE)
        while (recent.first().elapsed < elapsed - window) recent.removeFirst()
        if (elapsed - began.elapsed < SETTLED || fraction - began.fraction < LEARNT) return null
        val from = recent.first()
        val done = fraction - from.fraction
        if (done > 0) {
            val expected = elapsed + (1 - fraction) * (elapsed - from.elapsed) / done
            val shown = end
            if (shown == null || abs(expected - shown) > max(SLACK, (expected - elapsed) * DRIFT))
                end = expected
        }
        return end?.let { max(0.0, it - elapsed) }
    }

    private companion object {
        const val SHORTEST = 8.0
        const val SHARE = 0.6
        const val SETTLED = 1.5
        const val LEARNT = 0.01
        const val SLACK = 3.0
        const val DRIFT = 0.2
    }
}
