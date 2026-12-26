package so.cap.mobile.services.capture

import android.annotation.SuppressLint
import android.content.Context
import android.view.MotionEvent
import android.view.VelocityTracker
import android.view.ViewConfiguration
import android.widget.FrameLayout
import kotlin.math.hypot

internal interface CardHand {
    fun touched()

    fun held()

    fun dragged(byX: Float, byY: Float)

    fun released(velocityX: Float, velocityY: Float)
}

/**
 * Lets the whole card be dragged and held while what is on it can still be tapped. It works in
 * screen coordinates, because the card's window moves under the finger.
 */
@SuppressLint("ViewConstructor")
internal class CardFrame(context: Context, private val hand: CardHand) : FrameLayout(context) {
    private val slop = ViewConfiguration.get(context).scaledTouchSlop
    private val hold = Runnable {
        taken = true
        hand.held()
    }
    private var velocity: VelocityTracker? = null
    private var fromX = 0f
    private var fromY = 0f
    private var taken = false
    private var dragging = false

    /**
     * Android first offers a window that fits itself to what is in it the width of a dialog. It
     * offers more only if told that this is too narrow, and a card with a wide picture needs more.
     */
    override fun onMeasure(widthMeasureSpec: Int, heightMeasureSpec: Int) {
        super.onMeasure(widthMeasureSpec, heightMeasureSpec)
        if (measuredWidth >= MeasureSpec.getSize(widthMeasureSpec))
            setMeasuredDimension(measuredWidth or MEASURED_STATE_TOO_SMALL, measuredHeight)
    }

    override fun onInterceptTouchEvent(event: MotionEvent): Boolean = follow(event)

    @SuppressLint("ClickableViewAccessibility")
    override fun onTouchEvent(event: MotionEvent): Boolean {
        follow(event)
        return true
    }

    private fun follow(event: MotionEvent): Boolean {
        when (event.actionMasked) {
            MotionEvent.ACTION_DOWN -> {
                taken = false
                dragging = false
                fromX = event.rawX
                fromY = event.rawY
                velocity?.recycle()
                velocity = VelocityTracker.obtain()
                track(event)
                postDelayed(hold, ViewConfiguration.getLongPressTimeout().toLong())
                hand.touched()
            }
            MotionEvent.ACTION_MOVE -> {
                track(event)
                val byX = event.rawX - fromX
                val byY = event.rawY - fromY
                if (!dragging && hypot(byX, byY) > slop) {
                    removeCallbacks(hold)
                    dragging = true
                    taken = true
                    fromX = event.rawX
                    fromY = event.rawY
                } else if (dragging) {
                    hand.dragged(byX, byY)
                }
            }
            MotionEvent.ACTION_UP,
            MotionEvent.ACTION_CANCEL -> {
                removeCallbacks(hold)
                track(event)
                val speed = velocity
                speed?.computeCurrentVelocity(1_000)
                if (dragging && event.actionMasked == MotionEvent.ACTION_UP)
                    hand.released(speed?.xVelocity ?: 0f, speed?.yVelocity ?: 0f)
                else hand.released(0f, 0f)
                speed?.recycle()
                velocity = null
                dragging = false
            }
        }
        return taken
    }

    private fun track(event: MotionEvent) {
        val onScreen = MotionEvent.obtain(event)
        onScreen.setLocation(event.rawX, event.rawY)
        velocity?.addMovement(onScreen)
        onScreen.recycle()
    }
}
