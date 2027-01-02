package so.cap.mobile.features.launch

import android.animation.ValueAnimator
import android.app.Activity
import android.graphics.drawable.AnimatedVectorDrawable
import android.graphics.drawable.ColorDrawable
import android.graphics.drawable.InsetDrawable
import android.graphics.drawable.LayerDrawable
import android.os.Build
import android.os.SystemClock
import android.view.Choreographer
import android.view.Gravity
import android.view.View
import android.view.ViewGroup
import android.view.ViewTreeObserver
import android.view.animation.PathInterpolator
import android.widget.FrameLayout
import android.widget.ImageView
import android.window.SplashScreenView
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
import androidx.core.graphics.drawable.toDrawable
import androidx.core.view.children
import kotlin.math.pow
import kotlin.math.roundToInt
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapLockup

/**
 * How the splash's ring gets to the screen's mark. [pageFrom] and [pageTo] are the parts of the way
 * between which the page comes in.
 */
enum class LaunchFlight(
    internal val nanos: Float,
    internal val pageFrom: Float,
    internal val pageTo: Float,
) {
    /** The app says hello: the ring climbs over bare ground, clear of everything on the page. */
    Introduction(200_000_000f, 0.54f, 0.8f),

    /** Someone who is signed in came to do something: the ring is home as the page comes in. */
    Return(70_000_000f, 0.25f, 1f),
}

/**
 * Carries the ring from the splash to the logo on the first screen, so the app opens with one mark
 * instead of swapping two. No frame is held back for it: until there is a screen to show, the app
 * draws the splash's own picture.
 */
class LaunchMark {
    internal class Landing(val ring: Rect, val flight: LaunchFlight)

    internal var landing: Landing? = null

    /** The screen's own ring stays out of sight while the splash's ring is on its way to it. */
    internal var ringShown by mutableFloatStateOf(1f)
        private set

    /** The name comes in as the ring lands, so there is never a name with its ring elsewhere. */
    internal var nameShown by mutableFloatStateOf(1f)
        private set

    // The system can show the app for a frame between hiding its splash and handing it over, so the
    // app draws the same picture itself and flies that one.
    //
    // It waits two seconds for the app to take the splash. Then it closes the splash itself and
    // slides the whole window up by 20 dp, and an app that wakes up during that shows its ring
    // 20 dp low. A start that slow opens on its page instead, with no ring on the way.
    fun attach(activity: ComponentActivity) {
        val root = activity.window.decorView as ViewGroup
        val handsOver = Build.VERSION.SDK_INT >= Build.VERSION_CODES.S
        val leaving = if (handsOver) ringThatLeaves(activity) else null
        val icon = ImageView(activity)
        if (leaving == null) icon.setImageResource(R.drawable.launch_ring)
        else icon.setImageDrawable(InsetDrawable(leaving, RING_IN_ICON))
        val curtain = Curtain(activity, icon)
        root.addView(curtain)
        var began = 0L
        var handed = !handsOver
        var alone = false
        var ready = false
        var lifted = false
        fun systemCloses() = !handed && SystemClock.uptimeMillis() - began > SPLASH_CLOSES
        fun stay() {
            if (leaving == null) return
            leaving.stop()
            icon.setImageResource(R.drawable.launch_ring)
        }
        fun open() {
            curtain.alpha = 0f
            if (!lifted) root.post { root.removeView(curtain) }
            lifted = true
        }
        fun liftWhenReady() {
            if (lifted || !alone || !ready) return
            if (systemCloses()) {
                open()
                return
            }
            lifted = true
            stay()
            flyTo(curtain, icon) { root.removeView(curtain) }
        }
        activity.fullyDrawnReporter.addOnReportDrawnListener {
            ready = true
            liftWhenReady()
        }
        val handedOver = Runnable {
            alone = true
            liftWhenReady()
        }
        if (handsOver) {
            activity.splashScreen.setOnExitAnimationListener { splash ->
                splash.remove()
                if (!systemCloses()) {
                    handed = true
                    stay()
                }
                handedOver.run()
            }
        }
        root.onFirstFrame {
            began = SystemClock.uptimeMillis()
            leaving?.start()
            if (handsOver) {
                root.beforeEachFrame { frame ->
                    if (handed || SystemClock.uptimeMillis() - began > LATEST_HANDOVER) {
                        root.viewTreeObserver.removeOnPreDrawListener(frame)
                    } else if (systemCloses()) {
                        open()
                        root.children.filterIsInstance<SplashScreenView>().forEach { it.alpha = 0f }
                    }
                }
            }
            root.post { curtain.ground.drawPageUnseen() }
            root.postDelayed(handedOver, if (handsOver) LONGEST_HANDOVER else 0)
            root.postDelayed(
                {
                    ready = true
                    liftWhenReady()
                },
                LONGEST_WAIT,
            )
        }
    }

    // Runs on the render thread, because a start is this slow when the main thread is held up.
    private fun ringThatLeaves(activity: Activity) =
        if (ValueAnimator.areAnimatorsEnabled()) {
            activity.getDrawable(R.drawable.launch_ring_leaving) as AnimatedVectorDrawable
        } else {
            null
        }

    private fun View.beforeEachFrame(run: (ViewTreeObserver.OnPreDrawListener) -> Unit) {
        viewTreeObserver.addOnPreDrawListener(
            object : ViewTreeObserver.OnPreDrawListener {
                override fun onPreDraw(): Boolean {
                    run(this)
                    return true
                }
            }
        )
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

    private class Curtain(activity: Activity, icon: ImageView) : FrameLayout(activity) {
        val ground = Ground(activity.getColor(R.color.window_background))

        init {
            val density = resources.displayMetrics.density
            background = ground
            val side = (ICON_DP * density).roundToInt()
            addView(icon, FrameLayout.LayoutParams(side, side, Gravity.CENTER))
        }
    }

    private class Ground private constructor(private val sheets: List<ColorDrawable>) :
        LayerDrawable(sheets.toTypedArray()) {
        constructor(color: Int) : this(List(2) { color.toDrawable() })

        // What lies under an opaque ground is never drawn, so the page would be drawn for the first
        // time just as it comes in. One sheet short of opaque lets it be drawn but leaves a trace
        // of
        // it in sight. A second one covers the trace.
        fun drawPageUnseen() = sheets.forEach { it.alpha = 254 }

        fun showPage(part: Float) {
            if (part == 0f) return
            sheets[0].alpha = ((1f - part) * 255).roundToInt()
            sheets[1].alpha = 0
        }
    }

    private fun flyTo(cover: Curtain, icon: View, done: () -> Unit) {
        val landing = landing
        if (!ValueAnimator.areAnimatorsEnabled()) {
            done()
            return
        }
        if (landing == null || icon.width == 0) {
            // The ring stands on the dial's digits, so it goes first and is never seen across them.
            play(
                LaunchFlight.Return.nanos,
                { at ->
                    icon.alpha = 1f - part(0f, RING_GONE, at)
                    cover.ground.showPage(part(LaunchFlight.Return.pageFrom, 1f, at))
                },
                done,
            )
            return
        }
        val target = landing.ring
        val flight = landing.flight
        val place = IntArray(2)
        icon.getLocationInWindow(place)
        val dx = target.center.x - (place[0] + icon.width / 2f)
        val dy = target.center.y - (place[1] + icon.height / 2f)
        val shrink = target.width / (icon.width * RING_IN_ICON) - 1f
        ringShown = 0f
        nameShown = 0f
        play(
            flight.nanos,
            { at ->
                val moved = TRAVEL.getInterpolation(part(0f, LANDED, at))
                val across = 1f - (1f - moved).pow(3)
                icon.translationX = dx * across
                icon.translationY = dy * moved
                icon.scaleX = 1f + shrink * across
                icon.scaleY = icon.scaleX
                cover.ground.showPage(part(flight.pageFrom, flight.pageTo, at))
                nameShown = part(LANDED, 1f, at)
                ringShown = nameShown
            },
            done,
        )
    }

    // The first frames of a cold start are the slowest ones Cap draws. Counting each of them as a
    // short step keeps the flight whole, where an animator would skip to its end.
    private fun play(length: Float, onFrame: (Float) -> Unit, done: () -> Unit) {
        val choreographer = Choreographer.getInstance()
        choreographer.postFrameCallback(
            object : Choreographer.FrameCallback {
                private var at = 0f
                private var last = 0L

                override fun doFrame(now: Long) {
                    if (last != 0L) at += minOf(now - last, LONGEST_STEP) / length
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
        const val RING_GONE = 0.4f
        const val LONGEST_STEP = 34_000_000L
        const val LANDED = 0.8f
        const val LONGEST_WAIT = 600L
        const val LONGEST_HANDOVER = 500L
        const val SPLASH_CLOSES = 1_700L
        const val LATEST_HANDOVER = 10_000L
        val TRAVEL = PathInterpolator(0.2f, 0f, 0f, 1f)
    }
}

val LocalLaunchMark = staticCompositionLocalOf<LaunchMark?> { null }

/** Cap's ring and name on the first screen, where the splash's ring lands. */
@Composable
fun LaunchLockup(flight: LaunchFlight, modifier: Modifier = Modifier) {
    val mark = LocalLaunchMark.current
    CapLockup(
        modifier,
        ring =
            if (mark == null) Modifier
            else
                Modifier.onGloballyPositioned {
                        mark.landing = LaunchMark.Landing(it.boundsInWindow(), flight)
                    }
                    .graphicsLayer { alpha = mark.ringShown },
        name = if (mark == null) Modifier else Modifier.graphicsLayer { alpha = mark.nameShown },
    )
}
