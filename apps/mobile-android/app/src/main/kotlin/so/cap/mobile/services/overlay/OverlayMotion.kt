package so.cap.mobile.services.overlay

import android.animation.ValueAnimator
import android.content.Context
import android.view.Choreographer
import android.view.MotionEvent
import android.view.VelocityTracker
import android.view.ViewConfiguration
import kotlin.math.hypot
import so.cap.kit.SpringValue

internal class FrameLoop(private val onFrame: (seconds: Double) -> Boolean) :
    Choreographer.FrameCallback {
    private var running = false
    private var last = 0L

    fun start() {
        if (running) return
        running = true
        last = 0L
        Choreographer.getInstance().postFrameCallback(this)
    }

    fun stop() {
        running = false
        Choreographer.getInstance().removeFrameCallback(this)
    }

    override fun doFrame(nanos: Long) {
        if (!running) return
        val seconds = if (last == 0L) FIRST_FRAME else (nanos - last) / 1e9
        last = nanos
        if (onFrame(seconds.coerceAtMost(LONGEST_FRAME))) {
            Choreographer.getInstance().postFrameCallback(this)
        } else {
            running = false
        }
    }

    private companion object {
        const val FIRST_FRAME = 1.0 / 120
        const val LONGEST_FRAME = 0.05
    }
}

internal fun SpringValue.moveTo(target: Double, velocity: Double = this.velocity) {
    if (ValueAnimator.areAnimatorsEnabled()) springTo(target, velocity) else snapTo(target)
}

internal class ThrowGesture(context: Context, private val hand: Hand) {
    interface Hand {
        fun down() = Unit

        fun grabbed()

        fun dragged(byX: Float, byY: Float)

        fun thrown(velocityX: Float, velocityY: Float)

        fun tapped()

        fun let() = Unit
    }

    private val slop = ViewConfiguration.get(context).scaledTouchSlop
    private val fastest = ViewConfiguration.get(context).scaledMaximumFlingVelocity.toFloat()
    private var tracker: VelocityTracker? = null
    private var fromX = 0f
    private var fromY = 0f

    var dragging = false
        private set

    fun follow(event: MotionEvent): Boolean {
        when (event.actionMasked) {
            MotionEvent.ACTION_DOWN -> {
                dragging = false
                fromX = event.rawX
                fromY = event.rawY
                tracker?.recycle()
                tracker = VelocityTracker.obtain()
                track(event)
                hand.down()
            }
            MotionEvent.ACTION_MOVE -> {
                if (tracker == null) return true
                track(event)
                val byX = event.rawX - fromX
                val byY = event.rawY - fromY
                if (!dragging) {
                    val far = hypot(byX, byY)
                    if (far <= slop) return true
                    dragging = true
                    // A quick flick is already well past the slop when its first move arrives.
                    fromX += byX * slop / far
                    fromY += byY * slop / far
                    hand.grabbed()
                }
                hand.dragged(event.rawX - fromX, event.rawY - fromY)
            }
            MotionEvent.ACTION_UP -> {
                val velocity = tracker ?: return true
                track(event)
                velocity.computeCurrentVelocity(1_000, fastest)
                val velocityX = velocity.xVelocity
                val velocityY = velocity.yVelocity
                end()
                if (dragging) {
                    dragging = false
                    // On a busy phone the last move can be missing, and only the lift says where.
                    hand.dragged(event.rawX - fromX, event.rawY - fromY)
                    hand.thrown(velocityX, velocityY)
                } else {
                    hand.tapped()
                }
                hand.let()
            }
            MotionEvent.ACTION_CANCEL -> abandon()
        }
        return true
    }

    fun abandon() {
        if (tracker == null) return
        end()
        if (dragging) {
            dragging = false
            hand.thrown(0f, 0f)
        }
        hand.let()
    }

    private fun end() {
        tracker?.recycle()
        tracker = null
    }

    // The window moves under the finger, so only screen coordinates say how fast the finger went.
    private fun track(event: MotionEvent) {
        val onScreen = MotionEvent.obtain(event)
        onScreen.setLocation(event.rawX, event.rawY)
        tracker?.addMovement(onScreen)
        onScreen.recycle()
    }
}
