package so.cap.media

import kotlin.math.max
import kotlin.math.min

// When the encoder can't keep up, frames would be lost at random and the picture would stutter.
// Lowering the bitrate first and then the frame rate, evenly, keeps the motion regular.
internal class CaptureGovernor {
    class Step(val bitrate: Double, val divisor: Int)

    private var pressure = 0
    private var heat = 0
    private var slowSinceUs: Long? = null
    private var calmSinceUs: Long? = null
    private var raisedAtUs = Long.MIN_VALUE
    private var patienceUs = FIRST_PATIENCE_US

    val step: Step
        get() = STEPS[max(pressure, heat)]

    fun encoded(latencyUs: Long, nowUs: Long): Boolean {
        val before = step
        if (latencyUs > SLOW_US) {
            calmSinceUs = null
            val since = slowSinceUs ?: nowUs.also { slowSinceUs = it }
            if (nowUs - since >= HOLD_US && pressure < STEPS.lastIndex) {
                if (raisedAtUs != Long.MIN_VALUE && nowUs - raisedAtUs < patienceUs) {
                    patienceUs = min(patienceUs * 2, LONGEST_PATIENCE_US)
                }
                pressure += 1
                slowSinceUs = nowUs
            }
        } else {
            slowSinceUs = null
            if (latencyUs > CALM_US) {
                calmSinceUs = null
            } else if (pressure > 0) {
                val since = calmSinceUs ?: nowUs.also { calmSinceUs = it }
                if (nowUs - since >= patienceUs) {
                    pressure -= 1
                    raisedAtUs = nowUs
                    calmSinceUs = nowUs
                }
            }
        }
        return step !== before
    }

    fun heated(level: Int): Boolean {
        val before = step
        heat = level.coerceIn(0, STEPS.lastIndex)
        return step !== before
    }

    private companion object {
        val STEPS = listOf(Step(1.0, 1), Step(0.75, 1), Step(0.6, 2), Step(0.45, 3))
        const val SLOW_US = 250_000L
        const val CALM_US = 120_000L
        const val HOLD_US = 700_000L
        const val FIRST_PATIENCE_US = 8_000_000L
        const val LONGEST_PATIENCE_US = 120_000_000L
    }
}
