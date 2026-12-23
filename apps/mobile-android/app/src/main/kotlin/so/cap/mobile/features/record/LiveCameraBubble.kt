package so.cap.mobile.features.record

import android.content.Context
import android.hardware.camera2.CameraManager
import android.os.Handler
import android.os.Looper
import android.view.Surface
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.core.content.ContextCompat
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.compose.LocalLifecycleOwner
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.MainScope
import kotlinx.coroutines.cancel
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import so.cap.media.CameraCapture
import so.cap.media.GlFrameRenderer
import so.cap.mobile.services.BubbleCamera
import so.cap.mobile.services.ScreenRecordingService
import so.cap.mobile.services.ScreenRecordingState
import so.cap.mobile.services.StudioRecordingService
import so.cap.mobile.services.StudioRecordingState

// The camera is opened and closed from lifecycle callbacks and `active` is read when each one
// arrives, not from the next composition: a paused screen must let go of the camera before the
// screen capture consent returns and the recording service asks for it.
@Composable
fun LiveCameraBubble(active: () -> Boolean, modifier: Modifier = Modifier) {
    val context = LocalContext.current.applicationContext
    val lifecycle = LocalLifecycleOwner.current.lifecycle
    val preview = remember(context) { LiveCameraPreview(context) }
    val wanted = active()
    val facing by BubbleCamera.facing.collectAsState()
    LaunchedEffect(preview, facing) { preview.turn() }
    DisposableEffect(preview) { onDispose { preview.release() } }
    DisposableEffect(preview, lifecycle, wanted) {
        val observer = LifecycleEventObserver { _, event ->
            if (active() && event.targetState.isAtLeast(Lifecycle.State.RESUMED)) {
                preview.open()
            } else {
                preview.close()
            }
        }
        lifecycle.addObserver(observer)
        onDispose {
            lifecycle.removeObserver(observer)
            preview.close()
        }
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
    private var watch: CoroutineScope? = null

    // Another client (the Studio or overlay service finishing its recording) can still hold the
    // camera when the home screen returns, so a refused open waits for the camera to come free.
    private val availability =
        object : CameraManager.AvailabilityCallback() {
            override fun onCameraAvailable(cameraId: String) {
                if (wanted && !released && !recording())
                    camera?.open(BubbleCamera.available(context))
            }
        }

    fun setViewfinder(surface: Surface?) {
        viewfinder = surface
        renderer?.setViewfinder(surface)
    }

    fun open() {
        if (released || recording()) return
        wanted = true
        val capture = capture() ?: return
        if (!waiting) {
            waiting = true
            manager.registerAvailabilityCallback(availability, main)
        }
        if (watch == null) {
            watch =
                MainScope().also { scope ->
                    scope.launch {
                        combine(StudioRecordingService.current, ScreenRecordingService.current) {
                                studio,
                                screen ->
                                studio != StudioRecordingState.Idle ||
                                    screen != ScreenRecordingState.Idle
                            }
                            .first { it }
                        close()
                    }
                }
        }
        capture.open(BubbleCamera.available(context))
    }

    fun turn() {
        if (wanted) open()
    }

    fun close() {
        wanted = false
        watch?.cancel()
        watch = null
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

    private fun recording() =
        StudioRecordingService.current.value != StudioRecordingState.Idle ||
            ScreenRecordingService.current.value != ScreenRecordingState.Idle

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
