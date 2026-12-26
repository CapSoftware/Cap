package so.cap.mobile

import android.app.Activity
import android.content.res.Configuration
import android.os.Build
import android.view.View
import android.view.inputmethod.InputMethodManager
import android.view.inspector.WindowInspector
import androidx.compose.ui.test.IdlingResource
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsAnimationCompat
import androidx.core.view.WindowInsetsCompat

// The keyboard slides in and out on the system's clock, which the Compose test clock does not wait
// for, and it moves the layout under a pointer and under assertIsDisplayed. Busy while the keyboard
// is animating, and while it has been asked to show or hide and has not started yet. A focused
// field may never show one where a hardware keyboard is attached or no input method is enabled, so
// there only the animations count.
//
// A sheet or a dialog is a window of its own, and the focus of its field, the keyboard's insets
// and the keyboard's animation are reported to that window and not to the activity's. So every
// window of the app is watched: the keyboard has settled when the window that has focus shows it
// for its field, or when that window has no focused field and no window shows a keyboard. A field
// in a window that has lost focus to a sheet or a dialog does not count: the system has hidden its
// keyboard. While no window of the app has focus one is about to take it, and the keyboard can
// follow, so that is busy too: measured on API 37, a sheet's window is there for 0.26 to 0.53 s
// before it has focus. Before API 30 the keyboard's insets are worked out from a window's own
// frame, so a dialog that floats above the keyboard and pans never reports it: measured on API 29,
// the rename dialog's field has focus with the keyboard up and only the activity's window shows it.
// There a keyboard shown by any window of the app counts for the field.
internal class KeyboardSettled(activity: Activity) : IdlingResource {
    private val ime = WindowInsetsCompat.Type.ime()
    private val canShow =
        activity.resources.configuration.keyboard == Configuration.KEYBOARD_NOKEYS &&
            activity
                .getSystemService(InputMethodManager::class.java)
                .enabledInputMethodList
                .isNotEmpty()
    private val animations = mutableMapOf<View, MutableSet<WindowInsetsAnimationCompat>>()

    init {
        watch(activity.window.decorView)
    }

    private fun watch(window: View) {
        if (window in animations) return
        val running = mutableSetOf<WindowInsetsAnimationCompat>()
        animations[window] = running
        ViewCompat.setWindowInsetsAnimationCallback(
            window,
            object : WindowInsetsAnimationCompat.Callback(DISPATCH_MODE_CONTINUE_ON_SUBTREE) {
                override fun onPrepare(animation: WindowInsetsAnimationCompat) {
                    if (animation.typeMask and ime != 0) running += animation
                }

                override fun onProgress(
                    insets: WindowInsetsCompat,
                    runningAnimations: List<WindowInsetsAnimationCompat>,
                ) = insets

                override fun onEnd(animation: WindowInsetsAnimationCompat) {
                    running -= animation
                }
            },
        )
    }

    override val isIdleNow: Boolean
        get() {
            val windows = WindowInspector.getGlobalWindowViews()
            animations.keys.retainAll(windows.toSet())
            windows.forEach(::watch)
            if (animations.values.any { it.isNotEmpty() }) return false
            if (!canShow) return true
            val focused = windows.firstOrNull { it.hasWindowFocus() } ?: return false
            val showing = windows.filter {
                ViewCompat.getRootWindowInsets(it)?.isVisible(ime) == true
            }
            val editing = focused.findFocus()?.onCheckIsTextEditor() == true
            return when {
                !editing -> showing.isEmpty()
                Build.VERSION.SDK_INT >= Build.VERSION_CODES.R -> focused in showing
                else -> showing.isNotEmpty()
            }
        }
}
