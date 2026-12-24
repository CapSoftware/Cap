package so.cap.mobile.features.cap

import android.graphics.Bitmap
import android.graphics.Rect
import android.os.Handler
import android.os.Looper
import android.view.PixelCopy
import android.view.Surface
import android.view.SurfaceControl
import android.view.SurfaceHolder
import android.view.SurfaceView
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.key
import androidx.compose.ui.Modifier
import androidx.compose.ui.layout.boundsInWindow
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.viewinterop.AndroidView
import androidx.core.graphics.createBitmap
import kotlin.math.roundToInt

/**
 * What a player draws on, for as long as the player lives. It is moved between pages instead of
 * handing the decoder another surface: a decoder that changes surface can show black for one of its
 * pictures over and over, and the last picture would be lost with the page.
 */
internal class VideoScreen {
    private val control = SurfaceControl.Builder().setName("Cap video").setOpaque(true).build()
    val surface = Surface(control)
    private var host: SurfaceView? = null

    fun showOn(view: SurfaceView, width: Int, height: Int) {
        host = view
        SurfaceControl.Transaction()
            .reparent(control, view.surfaceControl)
            .setBufferSize(control, width, height)
            .setLayer(control, 1)
            .setVisibility(control, true)
            .apply()
    }

    fun leave(view: SurfaceView) {
        if (host !== view) return
        host = null
        SurfaceControl.Transaction().reparent(control, null).apply()
    }

    /** The picture that is on it, or null when the system won't give it. */
    fun copy(aspect: Float, onCopied: (Bitmap?) -> Unit) {
        val bitmap = createBitmap(widthOf(aspect), SCREEN_HEIGHT)
        try {
            PixelCopy.request(
                surface,
                bitmap,
                { onCopied(bitmap.takeIf { _ -> it == PixelCopy.SUCCESS }) },
                Handler(Looper.getMainLooper()),
            )
        } catch (_: IllegalArgumentException) {
            onCopied(null)
        }
    }

    fun release() {
        surface.release()
        control.release()
    }
}

/**
 * The video lies under the page, which leaves a hole for it, so playing costs the page nothing. The
 * system moves and scales it with whatever layer draws this, in the same frame, and anything that
 * clips the hole clips the video.
 */
@Composable
internal fun VideoSurface(player: CapPlayer, modifier: Modifier = Modifier) {
    val pictureInPicture = LocalPictureInPicture.current
    key(player) {
        AndroidView(
            factory = { context ->
                SurfaceView(context).apply {
                    holder.addCallback(ShowsVideo(this, player.screen))
                }
            },
            // One size for good. The system then only has to scale it, in the frame the page is in.
            // A new size would reach the screen before the page does, as a black flash.
            update = { it.holder.setFixedSize(widthOf(player.videoAspect), SCREEN_HEIGHT) },
            modifier =
                modifier
                    .fillMaxSize()
                    .clearAndSetSemantics {}
                    .onGloballyPositioned { coordinates ->
                        if (player.isPictureInPicture) return@onGloballyPositioned
                        val bounds = coordinates.boundsInWindow()
                        pictureInPicture?.placed(
                            player,
                            Rect(
                                bounds.left.roundToInt(),
                                bounds.top.roundToInt(),
                                bounds.right.roundToInt(),
                                bounds.bottom.roundToInt(),
                            ),
                        )
                    },
        )
    }
}

private fun widthOf(aspect: Float): Int = (SCREEN_HEIGHT * aspect).roundToInt()

private const val SCREEN_HEIGHT = 1080

private class ShowsVideo(private val view: SurfaceView, private val screen: VideoScreen) :
    SurfaceHolder.Callback {
    override fun surfaceCreated(holder: SurfaceHolder) {}

    override fun surfaceChanged(holder: SurfaceHolder, format: Int, width: Int, height: Int) =
        screen.showOn(view, width, height)

    override fun surfaceDestroyed(holder: SurfaceHolder) = screen.leave(view)
}
