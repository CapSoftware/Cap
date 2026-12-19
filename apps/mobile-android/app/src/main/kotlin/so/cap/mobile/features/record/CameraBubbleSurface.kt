package so.cap.mobile.features.record

import android.graphics.SurfaceTexture
import android.view.Surface
import android.view.TextureView
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.ui.Modifier
import androidx.compose.ui.viewinterop.AndroidView

// A SurfaceView ignores Compose clipping, scale and alpha: on some phones it showed as a square, or
// not at all under the recorder background. A TextureView composes like any other view.
@Composable
fun CameraBubbleSurface(onSurface: (Surface?) -> Unit, modifier: Modifier = Modifier) {
    val latest by rememberUpdatedState(onSurface)
    AndroidView(
        modifier = modifier,
        factory = { context ->
            TextureView(context).apply {
                isOpaque = false
                surfaceTextureListener =
                    object : TextureView.SurfaceTextureListener {
                        private var surface: Surface? = null

                        override fun onSurfaceTextureAvailable(
                            texture: SurfaceTexture,
                            width: Int,
                            height: Int,
                        ) {
                            texture.setDefaultBufferSize(width, height)
                            surface = Surface(texture).also { latest(it) }
                        }

                        override fun onSurfaceTextureSizeChanged(
                            texture: SurfaceTexture,
                            width: Int,
                            height: Int,
                        ) {
                            texture.setDefaultBufferSize(width, height)
                            latest(null)
                            latest(surface)
                        }

                        override fun onSurfaceTextureDestroyed(texture: SurfaceTexture): Boolean {
                            latest(null)
                            surface?.release()
                            surface = null
                            return true
                        }

                        override fun onSurfaceTextureUpdated(texture: SurfaceTexture) = Unit
                    }
            }
        },
    )
}
