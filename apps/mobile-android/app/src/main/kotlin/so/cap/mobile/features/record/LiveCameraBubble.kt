package so.cap.mobile.features.record

import android.content.Context
import android.hardware.camera2.CameraManager
import android.os.Handler
import android.os.Looper
import android.view.Surface
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.core.content.ContextCompat
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import so.cap.media.CameraCapture
import so.cap.media.GlFrameRenderer

@Composable
fun LiveCameraBubble(active: Boolean, modifier: Modifier = Modifier) {
    val context = LocalContext.current.applicationContext
    val lifecycle = LocalLifecycleOwner.current.lifecycle
    val state by lifecycle.currentStateFlow.collectAsState()
    val running = active && state.isAtLeast(Lifecycle.State.RESUMED)
    val preview = remember(context) { LiveCameraPreview(context) }
    DisposableEffect(preview) { onDispose { preview.release() } }
    DisposableEffect(preview, running) {
        if (running) preview.open()
        onDispose { preview.close() }
    }
    CameraBubbleSurface(onSurface = preview::setViewfinder, modifier = modifier)
}

internal class LiveCameraPreview(private val context: Context) {
    private val main = Handler(Looper.getMainLooper())
    private val manager = context.getSystemService(CameraManager::class.java)
    private var renderer: GlFrameRenderer? = null
    private var camera: CameraCapture? = null
    private var viewfinder: Surface? = null
    private var wanted = false
    private var released = false
    private var waiting = false

    // Another client (the Studio or overlay service finishing its recording) can still hold the
    // camera when the home screen returns, so a refused open waits for the camera to come free.
    private val availability =
        object : CameraManager.AvailabilityCallback() {
            override fun onCameraAvailable(cameraId: String) {
                if (wanted && !released) camera?.open(CameraCapture.Facing.FRONT)
            }
        }

    fun setViewfinder(surface: Surface?) {
        viewfinder = surface
        renderer?.setViewfinder(surface)
    }

    fun open() {
        if (released) return
        wanted = true
        val capture = capture() ?: return
        if (!waiting) {
            waiting = true
            manager.registerAvailabilityCallback(availability, main)
        }
        capture.open(CameraCapture.Facing.FRONT)
    }

    fun close() {
        wanted = false
        stopWaiting()
        camera?.close()
    }

    fun release() {
        close()
        released = true
        camera = null
        renderer?.release()
        renderer = null
    }

    private fun stopWaiting() {
        if (!waiting) return
        waiting = false
        manager.unregisterAvailabilityCallback(availability)
    }

    private fun capture(): CameraCapture? {
        camera?.let {
            return it
        }
        val frames =
            renderer
                ?: try {
                    GlFrameRenderer().also {
                        it.setDisplayRotation(
                            ContextCompat.getDisplayOrDefault(context).rotation * 90
                        )
                        it.setViewfinder(viewfinder)
                        renderer = it
                    }
                } catch (_: IllegalStateException) {
                    return null
                }
        return CameraCapture(
                context,
                frames,
                targetWidth = PREVIEW_LONG,
                targetHeight = PREVIEW_SHORT,
                onEvent = {},
            )
            .also { camera = it }
    }

    private companion object {
        const val PREVIEW_LONG = 640
        const val PREVIEW_SHORT = 480
    }
}
