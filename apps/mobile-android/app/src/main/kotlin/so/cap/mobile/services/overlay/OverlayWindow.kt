package so.cap.mobile.services.overlay

import android.annotation.SuppressLint
import android.graphics.PixelFormat
import android.os.Build
import android.view.Gravity
import android.view.View
import android.view.WindowManager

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
                    flags = flags or WindowManager.LayoutParams.FLAG_LAYOUT_NO_LIMITS
                    setFitInsetsTypes(0)
                } else {
                    layoutInDisplayCutoutMode =
                        WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_SHORT_EDGES
                }
                // Without this the window manager slides a window to each new position over 250 ms,
                // so it trails the finger, and a resize shows one frame of the old picture at the
                // new place.
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
                    setCanPlayMoveAnimation(false)
                }
                if (!touchable) {
                    flags = flags or WindowManager.LayoutParams.FLAG_NOT_TOUCHABLE
                }
            }

    private var added = false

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

    fun touchable(touchable: Boolean, alpha: Float = 1f) {
        val flag = WindowManager.LayoutParams.FLAG_NOT_TOUCHABLE
        val flags = if (touchable) params.flags and flag.inv() else params.flags or flag
        if (flags == params.flags && alpha == params.alpha) return
        params.flags = flags
        params.alpha = alpha
        update()
    }

    private fun update() {
        if (added) windows.updateViewLayout(root, params)
    }
}
