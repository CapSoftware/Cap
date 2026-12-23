package so.cap.mobile.features.launch

import android.animation.Animator
import android.animation.AnimatorListenerAdapter
import android.animation.ValueAnimator
import android.app.Activity
import android.graphics.drawable.Drawable
import android.os.Build
import android.os.SystemClock
import android.view.Gravity
import android.view.View
import android.view.ViewGroup
import android.view.ViewTreeObserver
import android.view.animation.PathInterpolator
import android.widget.FrameLayout
import android.widget.ImageView
import androidx.annotation.RequiresApi
import androidx.compose.runtime.Composable
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.layout.boundsInWindow
import androidx.compose.ui.layout.onGloballyPositioned
import kotlin.math.roundToInt
import so.cap.mobile.R

/**
 * Carries the ring from the splash to the lockup on the first screen, so the app opens on one mark
 * instead of swapping two. The first frame waits for that lockup, but never for long.
 */
class LaunchMark {
    internal var lockup: Rect? = null

    fun attach(activity: Activity) {
        val root = activity.window.decorView as ViewGroup
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            handOverSplash(activity)
            root.whenReady {}
        } else {
            val curtain = curtain(activity)
            root.addView(curtain)
            root.whenReady { flyTo(curtain, curtain.getChildAt(0)) { root.removeView(curtain) } }
        }
    }

    private fun View.whenReady(then: () -> Unit) {
        val deadline = SystemClock.uptimeMillis() + LONGEST_WAIT_MILLIS
        viewTreeObserver.addOnPreDrawListener(
            object : ViewTreeObserver.OnPreDrawListener {
                override fun onPreDraw(): Boolean {
                    if (lockup == null && SystemClock.uptimeMillis() < deadline) return false
                    viewTreeObserver.removeOnPreDrawListener(this)
                    then()
                    return true
                }
            }
        )
    }

    @RequiresApi(Build.VERSION_CODES.S)
    private fun handOverSplash(activity: Activity) {
        activity.splashScreen.setOnExitAnimationListener { splash ->
            splash.isClickable = false
            flyTo(splash, splash.iconView) { splash.remove() }
        }
    }

    private fun curtain(activity: Activity) =
        FrameLayout(activity).apply {
            setBackgroundResource(R.color.window_background)
            val side = (ICON_DP * resources.displayMetrics.density).roundToInt()
            addView(
                ImageView(activity).apply { setImageResource(R.drawable.launch_ring) },
                FrameLayout.LayoutParams(side, side, Gravity.CENTER),
            )
        }

    private fun flyTo(cover: View, icon: View?, done: () -> Unit) {
        val target = lockup
        if (!ValueAnimator.areAnimatorsEnabled()) {
            done()
            return
        }
        val ground: Drawable? = cover.background?.mutate()
        val flight = ValueAnimator.ofFloat(0f, 1f)
        flight.duration = FLIGHT_MILLIS
        flight.interpolator = null
        if (icon != null && target != null && icon.width > 0) {
            val place = IntArray(2)
            icon.getLocationInWindow(place)
            val dx = target.left + target.height / 2 - (place[0] + icon.width / 2f)
            val dy = target.center.y - (place[1] + icon.height / 2f)
            val shrink = target.height * RING_IN_LOCKUP / (icon.width * RING_IN_ICON) - 1f
            flight.addUpdateListener {
                val moved = TRAVEL.getInterpolation(it.animatedFraction)
                icon.translationX = dx * moved
                icon.translationY = dy * moved
                icon.scaleX = 1f + shrink * moved
                icon.scaleY = icon.scaleX
                val shown = 1f - ((it.animatedFraction - REVEAL_FROM) / (1f - REVEAL_FROM))
                ground?.alpha = (shown.coerceIn(0f, 1f) * 255).roundToInt()
            }
        } else {
            flight.addUpdateListener { cover.alpha = 1f - it.animatedFraction }
        }
        flight.addListener(
            object : AnimatorListenerAdapter() {
                override fun onAnimationEnd(animation: Animator) = done()
            }
        )
        flight.start()
    }

    private companion object {
        const val ICON_DP = 288
        const val RING_IN_ICON = 1f / 3f
        const val RING_IN_LOCKUP = 0.8f
        const val FLIGHT_MILLIS = 340L
        const val REVEAL_FROM = 0.45f
        const val LONGEST_WAIT_MILLIS = 600L
        val TRAVEL = PathInterpolator(0.2f, 0f, 0f, 1f)
    }
}

val LocalLaunchMark = staticCompositionLocalOf<LaunchMark?> { null }

/** Marks the Cap lockup a screen opens on as the place the splash ring lands. */
@Composable
fun Modifier.launchMark(): Modifier {
    val mark = LocalLaunchMark.current ?: return this
    return onGloballyPositioned { mark.lockup = it.boundsInWindow() }
}
