package so.cap.mobile.services.capture

import android.content.Context
import android.graphics.Bitmap
import android.graphics.Color
import android.graphics.Point
import android.graphics.Rect
import android.hardware.display.DisplayManager
import android.os.Build
import android.util.Size
import android.view.Display
import android.view.Surface
import android.view.WindowInsets
import android.view.WindowManager

/** The whole screen, and the [area] of it that is left between the system's bars and cutouts. */
internal data class CapturedScreen(val size: Size, val area: Rect) {
    companion object {
        /** [statusBar] is how tall it is, for Android 10, which won't say. */
        fun of(context: Context, statusBar: Int): CapturedScreen {
            val display =
                context
                    .getSystemService(DisplayManager::class.java)
                    .getDisplay(Display.DEFAULT_DISPLAY)
            if (Build.VERSION.SDK_INT < Build.VERSION_CODES.R) return of(display, statusBar)
            val metrics =
                context
                    .createDisplayContext(display)
                    .getSystemService(WindowManager::class.java)
                    .maximumWindowMetrics
            val edges =
                metrics.windowInsets.getInsetsIgnoringVisibility(
                    WindowInsets.Type.systemBars() or WindowInsets.Type.displayCutout()
                )
            val size = Size(metrics.bounds.width(), metrics.bounds.height())
            return CapturedScreen(
                size,
                Rect(
                    edges.left,
                    edges.top,
                    size.width - edges.right,
                    size.height - edges.bottom,
                ),
            )
        }

        @Suppress("DEPRECATION")
        private fun of(display: Display, statusBar: Int): CapturedScreen {
            val size = Point().also(display::getRealSize)
            val apps = Point().also(display::getSize)
            val cutout = display.cutout
            val left = cutout?.safeInsetLeft ?: 0
            val top = cutout?.safeInsetTop ?: 0
            val right = cutout?.safeInsetRight ?: 0
            // On its side the phone keeps the navigation buttons where they were in the hand.
            val buttons = size.x - apps.x - left - right
            val onLeft = display.rotation == Surface.ROTATION_270
            return CapturedScreen(
                Size(size.x, size.y),
                Rect(
                    left + if (onLeft) buttons else 0,
                    maxOf(statusBar, top),
                    size.x - right - if (onLeft) 0 else buttons,
                    apps.y + top,
                ),
            )
        }
    }
}

/**
 * What of [this] is left without the black Android puts beside an app that stays clear of the
 * cutout when the phone is on its side. An app that draws there keeps every pixel.
 */
internal fun Bitmap.withoutBlackSides(area: Rect): Rect {
    val left = if (isBlack(0, area.left)) area.left else 0
    val right = if (isBlack(area.right, width)) area.right else width
    return Rect(left, 0, right, height)
}

private fun Bitmap.isBlack(from: Int, to: Int): Boolean {
    if (to <= from) return false
    val pixels = IntArray((to - from) * height)
    getPixels(pixels, 0, to - from, from, 0, to - from, height)
    return pixels.all { it == Color.BLACK }
}
