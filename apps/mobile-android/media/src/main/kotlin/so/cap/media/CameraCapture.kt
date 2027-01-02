package so.cap.media

import android.content.Context
import android.graphics.SurfaceTexture
import android.hardware.camera2.CameraAccessException
import android.hardware.camera2.CameraCaptureSession
import android.hardware.camera2.CameraCharacteristics
import android.hardware.camera2.CameraDevice
import android.hardware.camera2.CameraManager
import android.hardware.camera2.CameraMetadata
import android.hardware.camera2.CaptureRequest
import android.hardware.camera2.params.OutputConfiguration
import android.hardware.camera2.params.SessionConfiguration
import android.os.Handler
import android.os.HandlerThread
import android.util.Range
import android.view.Surface
import java.util.concurrent.Executor
import java.util.concurrent.atomic.AtomicBoolean

class CameraCapture(
    context: Context,
    private val renderer: GlFrameRenderer,
    private val targetWidth: Int = CameraChoice.WIDTH,
    private val targetHeight: Int = CameraChoice.HEIGHT,
    private val targetFrameRate: Int = CameraChoice.FRAME_RATE,
    private val onEvent: (Event) -> Unit,
) {
    enum class Facing {
        FRONT,
        BACK,
    }

    sealed interface Event {
        class Running(val facing: Facing, val zoom: ClosedFloatingPointRange<Float> = 1f..1f) :
            Event

        data object Interrupted : Event

        class Failed(val message: String) : Event
    }

    private class Camera(
        val id: String,
        val facing: Facing,
        val source: FrameSource,
        val frameRate: Pair<Int, Int>?,
        val stabilised: Boolean,
        val optics: CameraOptics,
    )

    private class Attempt(val camera: Camera, val handler: Handler) {
        var device: CameraDevice? = null
        var running = false
        var ending = false
        var session: CameraCaptureSession? = null
        var request: CaptureRequest.Builder? = null
        var zoom = 1f
    }

    private val manager = context.getSystemService(CameraManager::class.java)
    private val lock = Any()
    private var thread: HandlerThread? = null
    private var wanted: Facing? = null
    private var attempt: Attempt? = null
    private val cameras = HashMap<Facing, Camera>()
    private val zooming = AtomicBoolean(false)
    @Volatile private var zoom = 1f

    fun open(facing: Facing) {
        want { facing }
    }

    fun flip() {
        want { current -> current?.let { if (it == Facing.FRONT) Facing.BACK else Facing.FRONT } }
    }

    fun close() {
        want { null }
    }

    private fun running(attempt: Attempt) =
        Event.Running(attempt.camera.facing, attempt.camera.optics.zoom)

    /** Fingers ask far more often than a camera can answer, so only the last request is sent. */
    fun zoom(ratio: Float) {
        zoom = ratio
        val handler = synchronized(lock) { thread?.looper }?.let(::Handler) ?: return
        if (!zooming.compareAndSet(false, true)) return
        handler.post {
            zooming.set(false)
            adjust { mine, request ->
                val optics = mine.camera.optics
                mine.zoom = zoom.coerceIn(optics.zoom)
                optics.zoom(request, mine.zoom)
                repeat(mine, request)
            }
        }
    }

    /**
     * Focuses and exposes for a point of the picture as it is shown, 0 to 1 each way from its top
     * left, then goes back to deciding for itself.
     */
    fun focus(x: Float, y: Float, displayRotation: Int, shownWidth: Int, shownHeight: Int) {
        val handler = synchronized(lock) { thread?.looper }?.let(::Handler) ?: return
        handler.post {
            adjust { mine, request ->
                val source = mine.camera.source
                val optics = mine.camera.optics
                if (!optics.aims) return@adjust
                val (across, down) =
                    CameraAim.unturned(x, y, source, displayRotation, shownWidth, shownHeight)
                val spot = optics.spot(across, down, source.width, source.height, mine.zoom)
                optics.aim(request, spot, mine.zoom)
                request.set(
                    CaptureRequest.CONTROL_AF_TRIGGER,
                    CameraMetadata.CONTROL_AF_TRIGGER_START,
                )
                mine.session?.capture(request.build(), null, null)
                request.set(
                    CaptureRequest.CONTROL_AF_TRIGGER,
                    CameraMetadata.CONTROL_AF_TRIGGER_IDLE,
                )
                repeat(mine, request)
                handler.removeCallbacksAndMessages(LET_GO)
                handler.postDelayed({ letGo(mine) }, LET_GO, AIM_MILLIS)
            }
        }
    }

    private fun letGo(aimed: Attempt) {
        adjust { mine, request ->
            if (mine !== aimed) return@adjust
            request.set(
                CaptureRequest.CONTROL_AF_MODE,
                CameraMetadata.CONTROL_AF_MODE_CONTINUOUS_VIDEO,
            )
            request.set(CaptureRequest.CONTROL_AF_REGIONS, null)
            request.set(CaptureRequest.CONTROL_AE_REGIONS, null)
            repeat(mine, request)
        }
    }

    private fun repeat(mine: Attempt, request: CaptureRequest.Builder) {
        mine.session?.setRepeatingRequest(request.build(), null, null)
    }

    private fun adjust(change: (Attempt, CaptureRequest.Builder) -> Unit) {
        val mine = attempt?.takeIf { it.running && !it.ending } ?: return
        val request = mine.request ?: return
        val device = mine.device ?: return
        guarded(mine, device) { change(mine, request) }
    }

    private fun want(next: (Facing?) -> Facing?) {
        synchronized(lock) {
            val facing = next(wanted)
            if (facing == null && wanted == null) return
            wanted = facing
            val running =
                thread
                    ?: HandlerThread("so.cap.media.CameraCapture").also {
                        it.start()
                        thread = it
                    }
            val handler = Handler(running.looper)
            handler.post { reconcile(handler) }
        }
    }

    // quitSafely still delivers what was already queued, so a reconcile can run on a thread that
    // rest() has ended. Its camera callbacks would all be dropped, so it must not open anything.
    private fun reconcile(handler: Handler) {
        val facing =
            synchronized(lock) {
                if (thread?.looper !== handler.looper) return
                wanted
            }
        val camera = facing?.let(::choose)
        if (facing != null && camera == null) {
            lose(null, Event.Failed(UNAVAILABLE))
            return reconcile(handler)
        }
        val active = attempt
        if (active != null) {
            if (active.ending) return
            if (active.camera.id == camera?.id) {
                if (active.running) onEvent(running(active))
                return
            }
            val device = active.device ?: return
            active.ending = true
            device.close()
            return
        }
        if (camera == null) return rest()
        val next = Attempt(camera, handler)
        attempt = next
        try {
            manager.openCamera(camera.id, executor(handler), callback(next))
        } catch (_: SecurityException) {
            refused(next)
        } catch (_: CameraAccessException) {
            refused(next)
        } catch (_: IllegalArgumentException) {
            refused(next)
        }
    }

    // A capture session reports onClosed from its finaliser, and the renderer can hand over its
    // surface late, both after this thread ended; posting to the ended thread logs a warning with
    // a stack trace each time.
    private fun executor(handler: Handler) = Executor { command ->
        synchronized(lock) { if (thread?.looper === handler.looper) handler.post(command) }
    }

    private fun rest() {
        synchronized(lock) {
            if (wanted != null || attempt != null) return
            thread?.quitSafely()
            thread = null
        }
    }

    private fun refused(refused: Attempt) {
        lose(refused, Event.Failed(UNAVAILABLE))
        refused.handler.post {
            if (attempt === refused && refused.device == null) {
                attempt = null
                reconcile(refused.handler)
            }
        }
    }

    private fun lose(lost: Attempt?, event: Event) {
        if (lost?.ending == true) return
        lost?.ending = true
        val facing = synchronized(lock) { wanted } ?: return
        val current = choose(facing)
        if (lost != null && current != null && current.id != lost.camera.id) return
        val report = synchronized(lock) { (wanted == facing).also { if (it) wanted = null } }
        if (report) onEvent(event)
    }

    private fun callback(mine: Attempt) =
        object : CameraDevice.StateCallback() {
            override fun onOpened(device: CameraDevice) {
                mine.device = device
                val facing = synchronized(lock) { wanted }
                if (mine.ending || facing?.let(::choose)?.id != mine.camera.id) {
                    mine.ending = true
                    device.close()
                    return
                }
                renderer.attachCamera(mine.camera.source) { surface ->
                    executor(mine.handler).execute { configure(mine, device, surface) }
                }
            }

            override fun onDisconnected(device: CameraDevice) {
                mine.device = device
                lose(mine, Event.Interrupted)
                device.close()
            }

            override fun onError(device: CameraDevice, error: Int) {
                mine.device = device
                lose(mine, Event.Failed(if (mine.running) STOPPED else UNAVAILABLE))
                device.close()
            }

            override fun onClosed(device: CameraDevice) {
                if (attempt === mine) attempt = null
                reconcile(mine.handler)
            }
        }

    private fun configure(mine: Attempt, device: CameraDevice, surface: Surface) {
        if (mine.ending) return
        val session =
            object : CameraCaptureSession.StateCallback() {
                override fun onConfigured(session: CameraCaptureSession) {
                    if (mine.ending) return
                    guarded(mine, device) {
                        val request = device.createCaptureRequest(CameraDevice.TEMPLATE_RECORD)
                        request.addTarget(surface)
                        mine.camera.frameRate?.let {
                            request.set(
                                CaptureRequest.CONTROL_AE_TARGET_FPS_RANGE,
                                Range(it.first, it.second),
                            )
                        }
                        if (mine.camera.stabilised) {
                            request.set(
                                CaptureRequest.CONTROL_VIDEO_STABILIZATION_MODE,
                                CameraMetadata.CONTROL_VIDEO_STABILIZATION_MODE_ON,
                            )
                        }
                        session.setRepeatingRequest(request.build(), null, null)
                        mine.running = true
                        mine.session = session
                        mine.request = request
                        onEvent(running(mine))
                    }
                }

                override fun onConfigureFailed(session: CameraCaptureSession) {
                    fail(mine, device)
                }
            }
        guarded(mine, device) {
            device.createCaptureSession(
                SessionConfiguration(
                    SessionConfiguration.SESSION_REGULAR,
                    listOf(OutputConfiguration(surface)),
                    executor(mine.handler),
                    session,
                )
            )
        }
    }

    private fun guarded(mine: Attempt, device: CameraDevice, block: () -> Unit) {
        try {
            block()
        } catch (_: CameraAccessException) {
            fail(mine, device)
        } catch (_: IllegalStateException) {
            fail(mine, device)
        } catch (_: IllegalArgumentException) {
            fail(mine, device)
        }
    }

    private fun fail(mine: Attempt, device: CameraDevice) {
        if (mine.ending) return
        lose(mine, Event.Failed(UNAVAILABLE))
        device.close()
    }

    private fun choose(facing: Facing): Camera? =
        cameras[facing] ?: find(facing)?.also { cameras[facing] = it }

    private fun find(facing: Facing): Camera? =
        try {
            val lens =
                if (facing == Facing.FRONT) CameraMetadata.LENS_FACING_FRONT
                else CameraMetadata.LENS_FACING_BACK
            val ids = manager.cameraIdList
            val id =
                ids.firstOrNull {
                    manager.getCameraCharacteristics(it).get(CameraCharacteristics.LENS_FACING) ==
                        lens
                } ?: ids.firstOrNull()
            id?.let { describe(it, manager.getCameraCharacteristics(it)) }
        } catch (_: CameraAccessException) {
            null
        } catch (_: IllegalArgumentException) {
            null
        }

    private fun describe(id: String, characteristics: CameraCharacteristics): Camera? {
        val orientation = characteristics.get(CameraCharacteristics.SENSOR_ORIENTATION)
        val lens = characteristics.get(CameraCharacteristics.LENS_FACING)
        val sizes =
            characteristics
                .get(CameraCharacteristics.SCALER_STREAM_CONFIGURATION_MAP)
                ?.getOutputSizes(SurfaceTexture::class.java)
                .orEmpty()
                .map { it.width to it.height }
        val size = CameraChoice.size(sizes, targetWidth, targetHeight)
        if (orientation == null || lens == null || size == null) return null
        val front = lens == CameraMetadata.LENS_FACING_FRONT
        val rates =
            characteristics
                .get(CameraCharacteristics.CONTROL_AE_AVAILABLE_TARGET_FPS_RANGES)
                .orEmpty()
                .map { it.lower to it.upper }
        val stabilisation =
            characteristics.get(CameraCharacteristics.CONTROL_AVAILABLE_VIDEO_STABILIZATION_MODES)
        val frameRate =
            VideoEncoderCapabilities.bestFrameRate(targetWidth, targetHeight, targetFrameRate)
                ?: targetFrameRate
        return Camera(
            id,
            if (front) Facing.FRONT else Facing.BACK,
            FrameSource(
                size.first,
                size.second,
                orientation,
                front,
                characteristics.get(CameraCharacteristics.SENSOR_INFO_TIMESTAMP_SOURCE) ==
                    CameraMetadata.SENSOR_INFO_TIMESTAMP_SOURCE_REALTIME,
            ),
            CameraChoice.frameRate(rates, frameRate),
            stabilisation?.contains(CameraMetadata.CONTROL_VIDEO_STABILIZATION_MODE_ON) == true,
            CameraOptics.of(characteristics),
        )
    }

    private companion object {
        const val UNAVAILABLE = "This device's camera isn't available."
        const val STOPPED = "The camera stopped unexpectedly."
        const val AIM_MILLIS = 5_000L
        val LET_GO = Any()
    }
}

internal object CameraChoice {
    const val WIDTH = 1920
    const val HEIGHT = 1080
    const val FRAME_RATE = 30

    fun size(
        sizes: List<Pair<Int, Int>>,
        width: Int = WIDTH,
        height: Int = HEIGHT,
    ): Pair<Int, Int>? {
        val fitting = sizes.filter { it.first <= width && it.second <= height }
        return fitting.maxByOrNull { it.first.toLong() * it.second }
            ?: sizes.minByOrNull { it.first.toLong() * it.second }
    }

    fun frameRate(
        ranges: List<Pair<Int, Int>>,
        target: Int = FRAME_RATE,
    ): Pair<Int, Int>? {
        ranges
            .filter { it.second == target }
            .maxByOrNull { it.first }
            ?.let {
                return it
            }
        ranges
            .filter { it.first <= target && target <= it.second }
            .minByOrNull { it.second - it.first }
            ?.let {
                return it
            }
        ranges
            .filter { it.second < target }
            .maxByOrNull { it.second }
            ?.let {
                return it
            }
        return ranges.minByOrNull { it.first }
    }
}
