package so.cap.mobile

import android.app.Activity
import android.content.res.Configuration
import android.view.inputmethod.InputMethodManager
import androidx.compose.ui.test.IdlingResource
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsAnimationCompat
import androidx.core.view.WindowInsetsCompat

// The keyboard slides in and out on the system's clock, which the Compose test clock does not wait
// for, and it moves the layout under a pointer and under assertIsDisplayed. Busy while the keyboard
// is animating, and while it has been asked to show or hide and has not started yet. A focused
// field may never show one where a hardware keyboard is attached or no input method is enabled, so
// there only the animations count.
internal class KeyboardSettled(activity: Activity) : IdlingResource {
    private val window = activity.window.decorView
    private val ime = WindowInsetsCompat.Type.ime()
    private val canShow =
        activity.resources.configuration.keyboard == Configuration.KEYBOARD_NOKEYS &&
            activity
                .getSystemService(InputMethodManager::class.java)
                .enabledInputMethodList
                .isNotEmpty()
    private val animations = mutableSetOf<WindowInsetsAnimationCompat>()

    init {
        ViewCompat.setWindowInsetsAnimationCallback(
            window,
            object : WindowInsetsAnimationCompat.Callback(DISPATCH_MODE_CONTINUE_ON_SUBTREE) {
                override fun onPrepare(animation: WindowInsetsAnimationCompat) {
                    if (animation.typeMask and ime != 0) animations += animation
                }

                override fun onProgress(
                    insets: WindowInsetsCompat,
                    runningAnimations: List<WindowInsetsAnimationCompat>,
                ) = insets

                override fun onEnd(animation: WindowInsetsAnimationCompat) {
                    animations -= animation
                }
            },
        )
    }

    override val isIdleNow: Boolean
        get() {
            if (animations.isNotEmpty()) return false
            if (!canShow) return true
            val shown = ViewCompat.getRootWindowInsets(window)?.isVisible(ime) ?: return true
            return shown == (window.findFocus()?.onCheckIsTextEditor() == true)
        }
}
