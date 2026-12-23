package so.cap.mobile.features.cap

import android.graphics.SurfaceTexture
import android.view.Surface
import android.view.TextureView
import androidx.compose.runtime.Composable
import androidx.compose.runtime.key
import androidx.compose.ui.Modifier
import androidx.compose.ui.viewinterop.AndroidView

/**
 * The video as a texture that reports when a picture is really on it. The player's own first frame
 * event comes from the decoder, which can be well ahead of the screen.
 */
@Composable
internal fun VideoTexture(player: CapPlayer, modifier: Modifier = Modifier) {
    key(player) {
        AndroidView(
            factory = { context ->
                TextureView(context).apply {
                    surfaceTextureListener = VideoTextureListener(player)
                }
            },
            modifier = modifier,
        )
    }
}

private class VideoTextureListener(private val player: CapPlayer) :
    TextureView.SurfaceTextureListener {
    private var surface: Surface? = null

    override fun onSurfaceTextureAvailable(texture: SurfaceTexture, width: Int, height: Int) {
        val created = Surface(texture)
        surface = created
        player.showOn(created)
    }

    override fun onSurfaceTextureSizeChanged(texture: SurfaceTexture, width: Int, height: Int) {}

    // Also called once for the empty texture, before the decoder has put anything on it.
    override fun onSurfaceTextureUpdated(texture: SurfaceTexture) {
        val stamp = texture.timestamp
        if (stamp != 0L) player.pictureShown(stamp)
    }

    override fun onSurfaceTextureDestroyed(texture: SurfaceTexture): Boolean {
        surface?.let {
            player.leave(it)
            it.release()
        }
        surface = null
        return true
    }
}
