package so.cap.mobile.features.auth

import kotlin.math.PI
import kotlin.math.abs
import kotlin.math.cos
import kotlin.math.sin

/**
 * One moment of the sign-in picture: a recording made on the dial, unrolled into the ruler people
 * watch it on. Seconds here are the recording's own, not the animation's.
 */
internal data class HeroScene(
    val recorded: Float,
    val hand: Float,
    val straight: Float,
    val link: Float,
    val reply: Float,
) {
    companion object {
        const val LENGTH = 20f
        const val REPLY_AT = 8f

        /** What is left on screen when motion is off: the finished recording and its link. */
        val Still = HeroScene(LENGTH, LENGTH, straight = 0f, link = 1f, reply = 0f)

        private const val PASSES = 2
        private const val REST = 12.6f
        private const val PASS = 15.4f

        const val DURATION = PASS * (PASSES - 1) + REST

        fun at(seconds: Float): HeroScene {
            val time = seconds.coerceIn(0f, DURATION)
            val pass = time % PASS
            return HeroScene(
                recorded = LENGTH * (ease(pass, 0.7f, 4.6f) - ease(pass, 14.5f, 15.3f)),
                hand =
                    LENGTH * (ease(pass, 0.7f, 4.6f) - ease(pass, 6.4f, 7.2f)) +
                        REPLY_AT * ease(pass, 7.5f, 10.2f) +
                        (LENGTH - REPLY_AT) * ease(pass, 12.8f, 13.6f) -
                        LENGTH * ease(pass, 14.5f, 15.3f),
                straight = ease(pass, 5.4f, 6.7f) - ease(pass, 13.3f, 14.5f),
                link = ease(pass, 4.6f, 5.1f) - ease(pass, 14.4f, 14.8f),
                reply = ease(pass, 10f, 10.5f) - ease(pass, 12.6f, 12.9f),
            )
        }

        private fun ease(time: Float, from: Float, to: Float): Float {
            val t = ((time - from) / (to - from)).coerceIn(0f, 1f)
            return t * t * t * (t * (t * 6 - 15) + 10)
        }
    }
}

/**
 * The recorded arc as it unrolls. Its length never changes, only its curve, so every tick keeps its
 * neighbours. Angles are clockwise from twelve o'clock.
 */
internal class UnrollingArc(
    private val centerX: Float,
    private val centerY: Float,
    private val radius: Float,
    private val rulerY: Float,
) {
    private val sweep = HeroScene.LENGTH / 60f * 2f * PI.toFloat()
    val length = radius * sweep

    var x = 0f
        private set

    var y = 0f
        private set

    /** The direction the hand leans in, in radians. */
    var angle = 0f
        private set

    fun moveTo(second: Float, straight: Float) {
        val along = (second / HeroScene.LENGTH - 0.5f) * length
        val curve = (1f - straight) / radius
        val lean = sweep / 2f * (1f - straight)
        val middleX = centerX + radius * sin(lean) * (1f - straight)
        val middleY = mix(centerY - radius * cos(sweep / 2f), rulerY, straight)
        val turned = curve * along
        val forward: Float
        val inward: Float
        if (abs(turned) < 1e-3f) {
            forward = along
            inward = curve * along * along / 2f
        } else {
            forward = sin(turned) / curve
            inward = (1f - cos(turned)) / curve
        }
        x = middleX + cos(lean) * forward - sin(lean) * inward
        y = middleY + sin(lean) * forward + cos(lean) * inward
        angle = lean + turned
    }
}

internal fun mix(from: Float, to: Float, amount: Float): Float = from + (to - from) * amount
