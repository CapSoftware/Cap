package so.cap.mobile.services.overlay

import android.annotation.SuppressLint
import android.graphics.PixelFormat
import android.graphics.Rect
import android.graphics.Region
import android.os.Build
import android.view.Gravity
import android.view.View
import android.view.WindowManager
import androidx.annotation.RequiresApi
import kotlin.math.roundToInt

// Every place in here is measured from the left edge of the screen, whichever way text runs.
@SuppressLint("RtlHardcoded")
internal class OverlayWindow(
    private val windows: WindowManager,
    val root: View,
    title: String,
    touchable: Boolean = true,
) {
    val params =
        WindowManager.LayoutParams(
                1,
                1,
                WindowManager.LayoutParams.TYPE_APPLICATION_OVERLAY,
                WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE or
                    WindowManager.LayoutParams.FLAG_NOT_TOUCH_MODAL or
                    WindowManager.LayoutParams.FLAG_LAYOUT_IN_SCREEN or
                    WindowManager.LayoutParams.FLAG_LAYOUT_NO_LIMITS or
                    WindowManager.LayoutParams.FLAG_HARDWARE_ACCELERATED,
                PixelFormat.TRANSLUCENT,
            )
            .apply {
                this.title = title
                gravity = Gravity.TOP or Gravity.LEFT
                windowAnimations = 0
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                    layoutInDisplayCutoutMode =
                        WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_ALWAYS
                    setFitInsetsTypes(0)
                } else {
                    layoutInDisplayCutoutMode =
                        WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_SHORT_EDGES
                }
                // Without this the window manager slides a window to each new position over 250 ms,
                // so it trails the finger.
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
                    setCanPlayMoveAnimation(false)
                }
                if (!touchable) {
                    flags = flags or WindowManager.LayoutParams.FLAG_NOT_TOUCHABLE
                }
            }

    private var added = false
    private var taken: Rect? = null

    init {
        root.layoutDirection = View.LAYOUT_DIRECTION_LTR
    }

    fun add(): Boolean =
        try {
            windows.addView(root, params)
            added = true
            true
        } catch (_: WindowManager.BadTokenException) {
            false
        }

    fun remove() {
        if (!added) return
        added = false
        try {
            windows.removeViewImmediate(root)
        } catch (_: IllegalArgumentException) {}
    }

    fun frame(left: Int, top: Int, width: Int, height: Int): Boolean {
        if (
            params.x == left && params.y == top && params.width == width && params.height == height
        ) {
            return false
        }
        params.x = left
        params.y = top
        params.width = width
        params.height = height
        update()
        return true
    }

    // A window that takes the keyboard's focus also takes Back, but must leave the keyboard itself
    // to the app underneath.
    fun touchable(touchable: Boolean, alpha: Float = 1f, takesBack: Boolean = false) {
        var flags = params.flags
        flags = flags.with(WindowManager.LayoutParams.FLAG_NOT_TOUCHABLE, !touchable)
        flags = flags.with(WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE, !takesBack)
        flags = flags.with(WindowManager.LayoutParams.FLAG_ALT_FOCUSABLE_IM, takesBack)
        if (flags == params.flags && alpha == params.alpha) return
        params.flags = flags
        params.alpha = alpha
        update()
    }

    /** Lets touches through everywhere but on [view], or takes them all again. */
    @RequiresApi(Build.VERSION_CODES.TIRAMISU)
    fun takesTouchesOn(view: View?) {
        val part = view?.run {
            Rect(0, 0, width, height).apply {
                offset(translationX.roundToInt(), translationY.roundToInt())
            }
        }
        if (part == taken) return
        val surface = root.rootSurfaceControl ?: return
        taken = part
        surface.setTouchableRegion(part?.let(::Region))
    }

    private fun Int.with(flag: Int, on: Boolean) = if (on) this or flag else this and flag.inv()

    private fun update() {
        if (added) windows.updateViewLayout(root, params)
    }
}
