package so.cap.mobile.services.capture

import android.annotation.SuppressLint
import android.content.Context
import android.graphics.PixelFormat
import android.graphics.Rect
import android.hardware.display.DisplayManager
import android.os.Build
import android.provider.Settings
import android.view.Display
import android.view.Gravity
import android.view.View
import android.view.WindowInsets
import android.view.WindowManager
import android.widget.FrameLayout
import androidx.compose.runtime.Composable
import androidx.compose.ui.platform.ComposeView
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleOwner
import androidx.lifecycle.LifecycleRegistry
import androidx.lifecycle.setViewTreeLifecycleOwner
import androidx.savedstate.SavedStateRegistry
import androidx.savedstate.SavedStateRegistryController
import androidx.savedstate.SavedStateRegistryOwner
import androidx.savedstate.setViewTreeSavedStateRegistryOwner

/** A context that windows over other apps can be added from, or null without the permission. */
internal fun overlayContext(context: Context): Context? {
    if (!Settings.canDrawOverlays(context)) return null
    val display =
        context.getSystemService(DisplayManager::class.java).getDisplay(Display.DEFAULT_DISPLAY)
            ?: return null
    val here = context.createDisplayContext(display)
    return if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R)
        here.createWindowContext(WindowManager.LayoutParams.TYPE_APPLICATION_OVERLAY, null)
    else here
}

/** Compose in a window over other apps, with the lifecycle an activity would otherwise give it. */
// Every place is measured from the right edge of the screen, whichever way text runs.
@SuppressLint("RtlHardcoded")
internal class ComposeOverlay(
    context: Context,
    title: String,
    frame: (Context) -> FrameLayout = ::FrameLayout,
    content: @Composable () -> Unit,
) : LifecycleOwner, SavedStateRegistryOwner {
    private val windows = context.getSystemService(WindowManager::class.java)
    private val registry = LifecycleRegistry(this)
    private val saved = SavedStateRegistryController.create(this)

    override val lifecycle: Lifecycle
        get() = registry

    override val savedStateRegistry: SavedStateRegistry
        get() = saved.savedStateRegistry

    val root = frame(context)

    val params =
        WindowManager.LayoutParams(
                WindowManager.LayoutParams.WRAP_CONTENT,
                WindowManager.LayoutParams.WRAP_CONTENT,
                WindowManager.LayoutParams.TYPE_APPLICATION_OVERLAY,
                WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE or
                    WindowManager.LayoutParams.FLAG_NOT_TOUCH_MODAL or
                    WindowManager.LayoutParams.FLAG_LAYOUT_NO_LIMITS or
                    WindowManager.LayoutParams.FLAG_HARDWARE_ACCELERATED,
                PixelFormat.TRANSLUCENT,
            )
            .apply {
                this.title = title
                gravity = Gravity.BOTTOM or Gravity.RIGHT
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                    layoutInDisplayCutoutMode =
                        WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_ALWAYS
                    flags = flags or WindowManager.LayoutParams.FLAG_LAYOUT_IN_SCREEN
                    setFitInsetsTypes(0)
                } else {
                    layoutInDisplayCutoutMode =
                        WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_SHORT_EDGES
                }
                // Otherwise the window slides to each new position by itself and trails the finger.
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
                    setCanPlayMoveAnimation(false)
                }
            }

    init {
        saved.performRestore(null)
        root.setViewTreeLifecycleOwner(this)
        root.setViewTreeSavedStateRegistryOwner(this)
        root.addView(ComposeView(context).apply { setContent(content) })
    }

    /** Takes the whole screen, under the system's bars too, so what is in it is where it says. */
    fun cover(context: Context) {
        params.width = WindowManager.LayoutParams.MATCH_PARENT
        params.height = WindowManager.LayoutParams.MATCH_PARENT
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) return
        // Android 10 ends such a window at the bars unless it is told how large to be.
        val screen = CapturedScreen.of(context, statusBar = 0).size
        params.width = screen.width
        params.height = screen.height
        params.gravity = Gravity.TOP or Gravity.LEFT
        params.flags = params.flags or WindowManager.LayoutParams.FLAG_LAYOUT_IN_SCREEN
    }

    fun open(): Boolean {
        registry.currentState = Lifecycle.State.RESUMED
        return try {
            windows.addView(root, params)
            true
        } catch (_: RuntimeException) {
            registry.currentState = Lifecycle.State.DESTROYED
            false
        }
    }

    fun update() {
        if (root.isAttachedToWindow) windows.updateViewLayout(root, params)
    }

    fun close() {
        if (registry.currentState == Lifecycle.State.DESTROYED) return
        registry.currentState = Lifecycle.State.DESTROYED
        try {
            windows.removeViewImmediate(root)
        } catch (_: IllegalArgumentException) {}
    }
}

/**
 * What system bars and cutouts take from each edge. Before Android 11 windows avoid them anyway.
 */
internal fun systemEdges(context: Context): Rect {
    if (Build.VERSION.SDK_INT < Build.VERSION_CODES.R) return Rect()
    val insets =
        context
            .getSystemService(WindowManager::class.java)
            .currentWindowMetrics
            .windowInsets
            .getInsetsIgnoringVisibility(
                WindowInsets.Type.systemBars() or WindowInsets.Type.displayCutout()
            )
    return Rect(insets.left, insets.top, insets.right, insets.bottom)
}

/** Runs [then] once what [this] shows now has reached the screen. */
internal fun View.afterDrawn(then: () -> Unit) {
    viewTreeObserver.registerFrameCommitCallback { post(then) }
    invalidate()
}
