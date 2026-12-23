package so.cap.mobile.services.overlay

import android.content.Context
import android.os.Build
import android.view.View
import android.view.WindowInsets
import android.view.WindowManager
import androidx.annotation.RequiresApi

// Our windows sit under the keyboard and hear about it only while they touch it, so moving one out
// of the way would look like the keyboard going. A hair-wide window down the whole edge always
// touches it.
internal class KeyboardWatch(
    context: Context,
    windows: WindowManager,
    private val onChanged: () -> Unit,
) {
    private val line = View(context)
    private val window = OverlayWindow(windows, line, TITLE, touchable = false)

    var height = 0
        private set

    fun add() {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.R) return
        listen()
        window.params.width = 1
        window.params.height = WindowManager.LayoutParams.MATCH_PARENT
        window.params.alpha = 0f
        window.add()
    }

    fun remove() = window.remove()

    @RequiresApi(Build.VERSION_CODES.R)
    private fun listen() {
        line.setOnApplyWindowInsetsListener { _, insets ->
            val now = insets.getInsets(WindowInsets.Type.ime()).bottom
            if (now != height) {
                height = now
                onChanged()
            }
            insets
        }
    }

    private companion object {
        const val TITLE = "Cap keyboard watch"
    }
}
