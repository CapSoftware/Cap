package so.cap.mobile.features.cap

import android.graphics.Rect
import android.os.Build
import android.view.Surface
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
import kotlin.math.roundToInt

/**
 * The video on its own surface under the page, which leaves a hole for it, so a playing video costs
 * the page nothing. The system moves and scales the surface with whatever layer draws this, in the
 * same frame, and anything that clips the hole clips the video.
 */
@Composable
internal fun VideoSurface(player: CapPlayer, modifier: Modifier = Modifier) {
    val pictureInPicture = LocalPictureInPicture.current
    key(player) {
        AndroidView(
            factory = { context ->
                SurfaceView(context).apply {
                    // Otherwise the picture is lost each time the app goes to the background.
                    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE)
                        setSurfaceLifecycle(SurfaceView.SURFACE_LIFECYCLE_FOLLOWS_ATTACHMENT)
                    holder.addCallback(VideoSurfaceCallback(player))
                }
            },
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

private class VideoSurfaceCallback(private val player: CapPlayer) : SurfaceHolder.Callback {
    private var surface: Surface? = null

    override fun surfaceCreated(holder: SurfaceHolder) {
        surface = holder.surface
        player.showOn(holder.surface)
    }

    override fun surfaceChanged(holder: SurfaceHolder, format: Int, width: Int, height: Int) {}

    override fun surfaceDestroyed(holder: SurfaceHolder) {
        surface?.let(player::leave)
        surface = null
    }
}
