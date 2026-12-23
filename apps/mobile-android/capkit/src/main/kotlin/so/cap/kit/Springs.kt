package so.cap.kit

import kotlin.math.abs
import kotlin.math.cos
import kotlin.math.exp
import kotlin.math.sin
import kotlin.math.sqrt

data class SpringSpec(val stiffness: Double, val damping: Double) {
    companion object {
        val SNAPPY = SpringSpec(stiffness = 900.0, damping = 0.86)
        val SMOOTH = SpringSpec(stiffness = 420.0, damping = 0.9)
        val THROWN = SpringSpec(stiffness = 260.0, damping = 0.78)
        val STILL = SpringSpec(stiffness = 520.0, damping = 1.0)
    }
}

class SpringValue(value: Double, var spec: SpringSpec, private val rest: Double = 0.5) {
    var value: Double = value
        private set

    var velocity: Double = 0.0
        private set

    var target: Double = value
        private set

    val settled: Boolean
        get() = value == target && velocity == 0.0

    fun snapTo(value: Double) {
        this.value = value
        target = value
        velocity = 0.0
    }

    fun springTo(target: Double, velocity: Double = this.velocity) {
        this.target = target
        this.velocity = velocity
    }

    fun step(seconds: Double) {
        if (settled || seconds <= 0.0) return
        val offset = value - target
        val frequency = sqrt(spec.stiffness)
        val nextOffset: Double
        if (spec.damping < 1.0) {
            val decay = spec.damping * frequency
            val ringing = frequency * sqrt(1.0 - spec.damping * spec.damping)
            val sine = (velocity + decay * offset) / ringing
            val fall = exp(-decay * seconds)
            val c = cos(ringing * seconds)
            val s = sin(ringing * seconds)
            nextOffset = fall * (offset * c + sine * s)
            velocity =
                fall *
                    ((sine * ringing - decay * offset) * c - (offset * ringing + decay * sine) * s)
        } else {
            val slope = velocity + frequency * offset
            val fall = exp(-frequency * seconds)
            nextOffset = (offset + slope * seconds) * fall
            velocity = (slope - frequency * (offset + slope * seconds)) * fall
        }
        value = target + nextOffset
        if (abs(nextOffset) < rest && abs(velocity) < rest * REST_SPEED) {
            value = target
            velocity = 0.0
        }
    }

    private companion object {
        const val REST_SPEED = 12.0
    }
}
