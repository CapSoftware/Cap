package so.cap.kit

import kotlin.math.abs
import kotlin.math.atan2
import kotlin.math.roundToInt
import kotlin.math.sign

/** The wait before a recording starts, as a hand on a 60 second dial. */
object StartDelay {
    val STOPS = listOf(0, 3, 5, 10)
    const val DEGREES_PER_SECOND = 6f

    private const val PULL_DEGREES = 5f

    fun degrees(seconds: Float): Float = seconds * DEGREES_PER_SECOND

    fun seconds(degrees: Float): Int = (degrees / DEGREES_PER_SECOND).roundToInt()

    /** Clockwise from twelve o'clock, -180 to 180. */
    fun degreesAt(x: Float, y: Float): Float =
        Math.toDegrees(atan2(x.toDouble(), -y.toDouble())).toFloat()

    fun held(degrees: Float, from: Int): Float =
        degrees.coerceIn(degrees(from.toFloat()), degrees(STOPS.last().toFloat()))

    /** Draws the hand towards a stop as it gets near, so a stop can be felt and not only seen. */
    fun pulled(degrees: Float): Float {
        val stop = degrees(nearest(degrees).toFloat())
        val distance = degrees - stop
        if (abs(distance) >= PULL_DEGREES) return degrees
        val share = abs(distance) / PULL_DEGREES
        return stop + sign(distance) * PULL_DEGREES * share * share
    }

    fun nearest(degrees: Float, from: Int = 0): Int =
        STOPS.filter { it >= from }.minBy { abs(degrees(it.toFloat()) - degrees) }

    fun crossed(before: Float, after: Float): Boolean = STOPS.any { stop ->
        val at = degrees(stop.toFloat())
        (before < at && after >= at) || (before > at && after <= at)
    }

    fun step(seconds: Int, by: Int, from: Int = 0): Int {
        val stops = STOPS.filter { it >= from }
        val index = stops.indexOf(nearest(degrees(seconds.toFloat()), from))
        return stops[(index + by).coerceIn(stops.indices)]
    }
}
