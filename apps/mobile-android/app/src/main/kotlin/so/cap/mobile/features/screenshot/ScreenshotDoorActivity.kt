package so.cap.mobile.features.screenshot

import android.app.ActivityOptions
import android.content.Context
import android.content.Intent
import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import android.graphics.RectF
import android.os.Build
import android.os.Bundle
import android.view.View
import android.view.WindowInsets
import androidx.activity.ComponentActivity
import androidx.activity.SystemBarStyle
import androidx.activity.enableEdgeToEdge
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.Size
import androidx.core.graphics.Insets
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat
import androidx.lifecycle.lifecycleScope
import kotlinx.coroutines.launch
import so.cap.mobile.CapApplication
import so.cap.mobile.MainActivity
import so.cap.mobile.app.AppServices
import so.cap.mobile.services.ScreenshotService

/**
 * The way into the editor from a notice or the card after a screenshot. Android paints an app's
 * first window before any of its code runs, in the colour of the activity it was asked for. Cap's
 * own is as light as the phone, and the editor is dark, so this one is asked for instead. It has
 * the picture up, where the editor will have it, while the rest of Cap starts behind it.
 */
class ScreenshotDoorActivity : ComponentActivity() {
    private var through = false

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val app = application as CapApplication
        val id = intent.getStringExtra(MainActivity.OPEN_SCREENSHOT)
        if (id == null || app.window.shows.value || !app.services.has(id)) {
            goThrough()
            return finish()
        }
        val dark = SystemBarStyle.dark(Color.TRANSPARENT)
        enableEdgeToEdge(dark, dark)
        val print = Print(this)
        setContentView(print)
        val read = app.services.screenshotAhead.start(id)
        lifecycleScope.launch {
            print.picture = read.plain()
            print.viewTreeObserver.registerFrameCommitCallback {
                if (print.picture != null) reportFullyDrawn()
                goThrough()
            }
            print.invalidate()
        }
    }

    override fun onStop() {
        super.onStop()
        finish()
    }

    private fun AppServices.has(id: String) =
        ScreenshotService.isProjectId(id) &&
            vault.credentials != null &&
            screenshotProjects.source(id).isFile

    private fun goThrough() {
        if (through || isFinishing) return
        through = true
        startActivity(
            Intent(intent)
                .setClass(this, MainActivity::class.java)
                .setFlags(Intent.FLAG_ACTIVITY_NEW_TASK),
            // The one kind of start for which Android leaves out Cap's own light first window.
            ActivityOptions.makeSceneTransitionAnimation(this).toBundle(),
        )
        // Before Android 14 the start itself still slides, with the home screen in the gap.
        @Suppress("DEPRECATION")
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.UPSIDE_DOWN_CAKE)
            overridePendingTransition(0, 0)
    }

    private class Print(context: Context) : View(context) {
        var picture: Bitmap? = null
            set(value) {
                field = value
                settle()
            }

        private val paint = Paint(Paint.FILTER_BITMAP_FLAG)
        private val place = RectF()
        private val within = RectF()

        override fun onSizeChanged(w: Int, h: Int, oldw: Int, oldh: Int) = settle()

        override fun onApplyWindowInsets(insets: WindowInsets): WindowInsets {
            settle()
            return super.onApplyWindowInsets(insets)
        }

        private fun settle() {
            within.setEmpty()
            invalidate()
            val picture = picture ?: return
            val stage = stage() ?: return
            val content = Rect(0f, 0f, picture.width.toFloat(), picture.height.toFloat())
            val margin = STAGE_MARGIN.value * resources.displayMetrics.density
            val view = resting(content, stage.size, margin)
            within.set(stage.left, stage.top, stage.right, stage.bottom)
            place.set(0f, 0f, content.width * view.scale, content.height * view.scale)
            place.offset(stage.left + view.x, stage.top + view.y)
        }

        override fun onDraw(canvas: Canvas) {
            val picture = picture ?: return
            if (within.isEmpty) return
            canvas.clipRect(within)
            canvas.drawBitmap(picture, null, place, paint)
        }

        private fun stage(): Rect? {
            val insets = ViewCompat.getRootWindowInsets(this) ?: return null
            // Larger words make the controls taller, and a wide window puts them beside the
            // picture. It then waits for the editor.
            if (resources.configuration.fontScale > 1f || width > height) return null
            return stageBehind(
                Size(width.toFloat(), height.toFloat()),
                insets.getInsets(
                    WindowInsetsCompat.Type.systemBars() or WindowInsetsCompat.Type.displayCutout()
                ),
                resources.displayMetrics.density,
            )
        }
    }

    companion object {
        fun intent(context: Context, id: String): Intent =
            Intent(context, ScreenshotDoorActivity::class.java)
                .setAction(MainActivity.OPEN_SCREENSHOT)
                .putExtra(MainActivity.OPEN_SCREENSHOT, id)
    }
}

/**
 * Where the editor has its picture in a [window] taller than wide, before any of it is laid out.
 */
fun stageBehind(window: Size, safe: Insets, density: Float): Rect =
    Rect(
        safe.left.toFloat(),
        safe.top + HEADER_HEIGHT.value * density,
        window.width - safe.right,
        window.height - safe.bottom - DOCK_HEIGHT.value * density,
    )
