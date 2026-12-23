package so.cap.mobile

import android.app.Activity
import android.os.SystemClock
import android.view.ViewTreeObserver
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.staticCompositionLocalOf

/**
 * Android grows a notice into whatever Cap draws first. When Cap is opened for one thing, that
 * should be the thing itself, so nothing is drawn until its page says it is there.
 */
class FirstFrame {
    var held = false
        private set

    private var shown: String? = null

    fun shows(page: String) = page == shown

    fun hold(activity: Activity) {
        if (held) return
        held = true
        val root = activity.window.decorView
        var until = 0L
        root.viewTreeObserver.addOnPreDrawListener(
            object : ViewTreeObserver.OnPreDrawListener {
                override fun onPreDraw(): Boolean {
                    val now = SystemClock.uptimeMillis()
                    if (until == 0L) until = now + LONGEST_WAIT
                    if (held && now < until) return false
                    held = false
                    root.viewTreeObserver.removeOnPreDrawListener(this)
                    return true
                }
            }
        )
    }

    fun release() {
        held = false
    }

    /** Called by the page itself, once it has everything it shows. */
    @Composable
    fun Shows(page: String) =
        DisposableEffect(page) {
            shown = page
            release()
            onDispose { if (shown == page) shown = null }
        }

    private companion object {
        const val LONGEST_WAIT = 500L
    }
}

val LocalFirstFrame = staticCompositionLocalOf { FirstFrame() }
