package so.cap.mobile.features.launch

import android.animation.ValueAnimator
import android.app.Activity
import android.graphics.drawable.ColorDrawable
import android.os.Build
import android.view.Choreographer
import android.view.Gravity
import android.view.View
import android.view.ViewGroup
import android.view.ViewTreeObserver
import android.view.animation.PathInterpolator
import android.widget.FrameLayout
import android.widget.ImageView
import androidx.activity.ComponentActivity
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.setValue
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.layout.boundsInWindow
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.unit.dp
import kotlin.math.pow
import kotlin.math.roundToInt
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapLockup

/**
 * Carries the ring from the splash to the logo on the first screen, so the app opens on one mark
 * instead of swapping two. No frame is held back for it: until there is a screen to show, the app
 * draws the splash's own picture.
 */
class LaunchMark {
    internal var ring: Rect? = null

    /** The screen's own ring stays out of sight while the splash's ring is on its way to it. */
    internal var ringShown by mutableFloatStateOf(1f)
        private set

    /** The name comes in with the ring, so there is never a name with a gap where its ring goes. */
    internal var nameShown by mutableFloatStateOf(1f)
        private set

    // The system can show the app for a frame between hiding its splash and handing it over, so the
    // app draws the same picture itself and flies that one.
    fun attach(activity: ComponentActivity) {
        val root = activity.window.decorView as ViewGroup
        val curtain = curtain(activity)
        root.addView(curtain)
        var alone = false
        var ready = false
        var lifted = false
        fun liftWhenReady() {
            if (lifted || !alone || !ready) return
            lifted = true
            flyTo(curtain, curtain.getChildAt(0)) { root.removeView(curtain) }
        }
        activity.fullyDrawnReporter.addOnReportDrawnListener {
            ready = true
            liftWhenReady()
        }
        val handedOver = Runnable {
            alone = true
            liftWhenReady()
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            activity.splashScreen.setOnExitAnimationListener { splash ->
                splash.remove()
                handedOver.run()
            }
        }
        root.onFirstFrame {
            // What lies under an opaque ground is never drawn, so the page would be drawn for the
            // first time just as the ring sets off. One step short of opaque looks the same.
            root.post { curtain.background.alpha = 254 }
            val handover =
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) LONGEST_HANDOVER else 0
            root.postDelayed(handedOver, handover)
            root.postDelayed(
                {
                    ready = true
                    liftWhenReady()
                },
                LONGEST_WAIT,
            )
        }
    }

    private fun View.onFirstFrame(then: () -> Unit) {
        viewTreeObserver.addOnPreDrawListener(
            object : ViewTreeObserver.OnPreDrawListener {
                override fun onPreDraw(): Boolean {
                    viewTreeObserver.removeOnPreDrawListener(this)
                    then()
                    return true
                }
            }
        )
    }

    private fun curtain(activity: Activity) =
        FrameLayout(activity).apply {
            val density = resources.displayMetrics.density
            background = ColorDrawable(activity.getColor(R.color.window_background))
            val side = (ICON_DP * density).roundToInt()
            addView(
                ImageView(activity).apply { setImageResource(R.drawable.launch_ring) },
                FrameLayout.LayoutParams(side, side, Gravity.CENTER),
            )
        }

    // The ring climbs over bare ground. The page comes in whole once the ring is above everything
    // that can be pressed, and the name joins the ring as it lands.
    private fun flyTo(cover: View, icon: View, done: () -> Unit) {
        val target = ring
        if (!ValueAnimator.areAnimatorsEnabled()) {
            done()
            return
        }
        if (target == null || icon.width == 0) {
            play({ cover.alpha = 1f - it }, done)
            return
        }
        val place = IntArray(2)
        icon.getLocationInWindow(place)
        val dx = target.center.x - (place[0] + icon.width / 2f)
        val dy = target.center.y - (place[1] + icon.height / 2f)
        val shrink = target.width / (icon.width * RING_IN_ICON) - 1f
        ringShown = 0f
        nameShown = 0f
        play(
            { at ->
                val moved = TRAVEL.getInterpolation(at)
                val across = 1f - (1f - moved).pow(3)
                icon.translationX = dx * across
                icon.translationY = dy * moved
                icon.scaleX = 1f + shrink * across
                icon.scaleY = icon.scaleX
                val page = part(PAGE_FROM, PAGE_TO, at)
                cover.background.alpha = minOf(254, ((1f - page) * 255).roundToInt())
                nameShown = part(NAME_FROM, 1f, at)
                ringShown = part(RING_FROM, 1f, at)
            },
            done,
        )
    }

    // The first frames of a cold start are the slowest ones Cap draws. Counting each of them as a
    // short step keeps the flight whole, where an animator would skip to its end.
    private fun play(onFrame: (Float) -> Unit, done: () -> Unit) {
        val choreographer = Choreographer.getInstance()
        choreographer.postFrameCallback(
            object : Choreographer.FrameCallback {
                private var at = 0f
                private var last = 0L

                override fun doFrame(now: Long) {
                    if (last != 0L) at += minOf(now - last, LONGEST_STEP) / FLIGHT
                    last = now
                    onFrame(at.coerceAtMost(1f))
                    if (at < 1f) choreographer.postFrameCallback(this) else done()
                }
            }
        )
    }

    private fun part(from: Float, to: Float, at: Float) =
        ((at - from) / (to - from)).coerceIn(0f, 1f)

    private companion object {
        const val ICON_DP = 288
        const val RING_IN_ICON = 1f / 3f
        const val FLIGHT = 200_000_000f
        const val LONGEST_STEP = 34_000_000L
        const val PAGE_FROM = 0.54f
        const val PAGE_TO = 0.8f
        const val NAME_FROM = 0.64f
        const val RING_FROM = 0.75f
        const val LONGEST_WAIT = 600L
        const val LONGEST_HANDOVER = 500L
        val TRAVEL = PathInterpolator(0.2f, 0f, 0f, 1f)
    }
}

val LocalLaunchMark = staticCompositionLocalOf<LaunchMark?> { null }

/** Cap's ring and name on the screen the app opens on, where the splash's ring lands. */
@Composable
fun LaunchLockup(modifier: Modifier = Modifier) {
    val mark = LocalLaunchMark.current
    CapLockup(
        modifier,
        ring =
            if (mark == null) Modifier
            else
                Modifier.onGloballyPositioned { mark.ring = it.boundsInWindow() }
                    .graphicsLayer { alpha = mark.ringShown },
        name =
            if (mark == null) Modifier
            else
                Modifier.graphicsLayer {
                    alpha = mark.nameShown
                    translationX = (mark.nameShown - 1f) * NAME_TRAVEL.toPx()
                },
    )
}

private val NAME_TRAVEL = 6.dp
