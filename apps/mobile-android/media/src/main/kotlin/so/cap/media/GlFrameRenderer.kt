package so.cap.media

import android.graphics.PixelFormat
import android.graphics.SurfaceTexture
import android.hardware.HardwareBuffer
import android.media.ImageReader
import android.media.ImageWriter
import android.opengl.EGL14
import android.opengl.EGLConfig
import android.opengl.EGLContext
import android.opengl.EGLDisplay
import android.opengl.EGLExt
import android.opengl.EGLSurface
import android.opengl.GLES11Ext
import android.opengl.GLES20
import android.os.Handler
import android.os.HandlerThread
import android.os.Process
import android.os.SystemClock
import android.view.Surface
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.util.concurrent.CompletableFuture
import kotlin.math.abs
import kotlin.math.max
import kotlin.math.min

object CaptureClock {
    fun nowNs(): Long = SystemClock.elapsedRealtimeNanos()

    fun nowUs(): Long = nowNs() / 1_000
}

internal class FrameClock
private constructor(private var offsetNs: Long?, private val farthestAheadNs: Long) {
    constructor(realtime: Boolean) : this(if (realtime) 0L else null, Long.MAX_VALUE)

    var lastInputNs = Long.MIN_VALUE
        private set

    // Some cameras stamp frames on another clock than the one they report (Samsung Exynos,
    // androidx b/197805856) and the API 29 emulator's image camera runs its clock 1000 times
    // slow. Stamps that trail the capture clock are therefore tied to their arrival instead.
    fun stamp(timeNs: Long, nowNs: Long): Long {
        lastInputNs = timeNs
        val known = offsetNs
        val lateNs = known?.let { nowNs - (timeNs + it) }
        val offset =
            if (known == null || lateNs == null || lateNs > STALE_NS || -lateNs > farthestAheadNs) {
                nowNs - timeNs
            } else {
                known
            }
        offsetNs = offset
        return timeNs + offset
    }

    companion object {
        private const val STALE_NS = 1_000_000_000L
        private const val AHEAD_NS = 100_000_000L

        // The display stamps its pictures on the clock that stops while the phone sleeps. Moving
        // them to the capture clock by the difference between the two keeps sound and picture
        // together; going by when the first one arrived would build its delay into the recording.
        fun screen(sleptNs: Long) = FrameClock(sleptNs, AHEAD_NS)
    }
}

internal class FrameSource(
    val width: Int,
    val height: Int,
    val sensorOrientation: Int,
    val front: Boolean,
    val realtimeTimestamps: Boolean,
)

/**
 * Starting OpenGL takes tens of milliseconds. Without [awaitStart] the constructor returns at once
 * and a renderer that could not start draws nothing. With it the constructor throws instead.
 */
class GlFrameRenderer(awaitStart: Boolean = true) {
    private class Frame(val sampling: Affine, val source: FrameSource)

    private class Target(val width: Int, val height: Int, val lost: (Surface) -> Unit)

    private class Output(
        val input: Surface,
        val surface: EGLSurface,
        val target: Target,
        val relay: Relay?,
    ) {
        val framing = Framing(mirrored = false)
    }

    private class Viewfinder(val surface: EGLSurface) {
        val framing = Framing()
        val size = IntArray(2)
    }

    private class Framing(private val mirrored: Boolean? = null) {
        private val matrix = FloatArray(9)
        private var frame: Frame? = null
        private var rotation = 0
        private var width = 0
        private var height = 0

        fun of(frame: Frame, rotation: Int, width: Int, height: Int): FloatArray {
            if (
                frame !== this.frame ||
                    rotation != this.rotation ||
                    width != this.width ||
                    height != this.height
            ) {
                val source = frame.source
                val mirror = mirrored ?: source.front
                val cover =
                    FrameGeometry.cover(
                        source.width,
                        source.height,
                        rotation,
                        width,
                        height,
                        mirror,
                    )
                (frame.sampling * cover).columnMajor().copyInto(matrix)
                this.frame = frame
                this.rotation = rotation
                this.width = width
                this.height = height
            }
            return matrix
        }
    }

    private val thread =
        HandlerThread("so.cap.media.GlFrameRenderer", Process.THREAD_PRIORITY_DISPLAY).apply {
            start()
        }
    internal val handler = Handler(thread.looper)
    private val matrix = FloatArray(16)
    private val lastMatrix = FloatArray(16)
    private val hold = Runnable {
        repeat()
        if (encoder != null) scheduleHold()
    }
    private val beginStill = Runnable { open() }
    private val backInSight = Runnable {
        outOfSight = false
        latch(newest = true)
    }
    private var display: EGLDisplay = EGL14.EGL_NO_DISPLAY
    private var context: EGLContext = EGL14.EGL_NO_CONTEXT
    private var idle: EGLSurface = EGL14.EGL_NO_SURFACE
    private var config: EGLConfig? = null
    private var program = 0
    private var transform = 0
    private var texture = 0
    private var input: SurfaceTexture? = null
    private var inputSurface: Surface? = null
    private var source: FrameSource? = null
    private var clock: FrameClock? = null
    private var pacer = FramePacer(null)
    private var frame: Frame? = null
    private var displayRotation = 0
    private var target: Target? = null
    private var encoder: Output? = null
    private var holding = false
    private var outOfSight = false
    private var beginNs: Long? = null
    private var settleNs = 0L
    private var current: EGLSurface? = null
    private var lastEncodedNs = Long.MIN_VALUE
    @Volatile private var handingOverNs = 0L
    private var viewfinder: Viewfinder? = null
    private var released = false

    init {
        val ready = CompletableFuture<RuntimeException?>()
        handler.post {
            try {
                setUp()
                ready.complete(null)
            } catch (error: RuntimeException) {
                tearDown()
                ready.complete(error)
            }
        }
        if (awaitStart) {
            ready.get()?.let {
                throw IllegalStateException("The frame renderer couldn't start", it)
            }
        }
    }

    internal fun attachCamera(source: FrameSource, ready: (Surface) -> Unit) =
        attach(source, null, { FrameClock(source.realtimeTimestamps) }, ready)

    fun attachScreen(
        width: Int,
        height: Int,
        fps: Int,
        ready: (Surface) -> Unit,
    ) =
        attach(
            FrameSource(width, height, 0, front = false, realtimeTimestamps = false),
            FramePacer(fps),
            { FrameClock.screen(CaptureClock.nowNs() - System.nanoTime()) },
            ready,
        )

    private fun attach(
        source: FrameSource,
        pacer: FramePacer?,
        clock: () -> FrameClock,
        ready: (Surface) -> Unit,
    ) {
        handler.post {
            val surface = inputSurface
            if (released || surface == null) return@post
            this.source = source
            if (pacer != null) {
                pacer.divisor = this.pacer.divisor
                this.pacer = pacer
            }
            this.clock = clock()
            input?.setDefaultBufferSize(source.width, source.height)
            ready(surface)
        }
    }

    fun setDisplayRotation(degrees: Int) {
        handler.post {
            if (released) return@post
            displayRotation = degrees
            show()
        }
    }

    // From Android 17 an app that is recorded on its own turns black once it is out of sight.
    // Closing it is announced just before, so the recording ends on the app's last picture. Going
    // home is announced a third of a second after, and then the black is what is held.
    fun setOutOfSight(outOfSight: Boolean) {
        handler.post {
            handler.removeCallbacks(backInSight)
            if (released) return@post
            if (outOfSight) this.outOfSight = true
            else if (this.outOfSight) handler.postDelayed(backInSight, OPENING_MILLIS)
        }
    }

    fun setViewfinder(surface: Surface?) {
        handler.post {
            if (released) return@post
            dropViewfinder()
            val window = surface?.let(::window) ?: return@post
            viewfinder = Viewfinder(window)
            if (use(window)) EGL14.eglSwapInterval(display, 0)
            show()
        }
    }

    fun startEncoding(surface: Surface, width: Int, height: Int, failed: () -> Unit) =
        startEncoding(surface, Target(width, height) { failed() }, held = false)

    fun encodeInto(writer: SegmentWriter, width: Int, height: Int, held: Boolean = true) {
        writer.follow(
            object : SegmentWriter.Input {
                override val handingOverNs: Long
                    get() = this@GlFrameRenderer.handingOverNs

                override fun encodeTo(surface: Surface) = moveEncoding(surface)

                override fun pace(divisor: Int) {
                    handler.post { pacer.divisor = divisor }
                }
            }
        )
        startEncoding(
            writer.inputSurface,
            Target(width, height, writer::surfaceFailed),
            held,
        )
    }

    private fun startEncoding(surface: Surface, target: Target, held: Boolean) {
        handler.post {
            if (released) return@post
            dropEncoder()
            this.target = target
            holding = held
            beginNs = null
            lastEncodedNs = Long.MIN_VALUE
            encoder = output(surface, target) ?: return@post target.lost(surface)
        }
    }

    private fun moveEncoding(surface: Surface) {
        handler.post {
            val target = target
            if (released || target == null) return@post
            dropEncoder()
            encoder = output(surface, target) ?: return@post target.lost(surface)
            if (holding) return@post
            encode(CaptureClock.nowNs())
            if (encoder != null) scheduleHold()
        }
    }

    fun begin(atNs: Long, settleNs: Long = 0) {
        handler.post {
            if (released || !holding) return@post
            beginNs = atNs
            this.settleNs = settleNs
            val waitNs = atNs + settleNs + STILL_NS - CaptureClock.nowNs()
            handler.postDelayed(beginStill, max(0, waitNs / 1_000_000))
        }
    }

    // The first picture is stamped with the moment recording was meant to begin. It is the first
    // one drawn once a countdown has had time to leave the screen, or the newest one if nothing on
    // the screen is moving.
    private fun open() {
        val at = beginNs
        if (!holding || at == null || frame == null) return
        handler.removeCallbacks(beginStill)
        holding = false
        beginNs = null
        pacer.begin(at)
        if (encode(at)) scheduleHold()
    }

    fun stopEncoding(stopped: () -> Unit) {
        val posted = handler.post {
            handler.removeCallbacks(beginStill)
            target = null
            holding = false
            dropEncoder()
            stopped()
        }
        if (!posted) stopped()
    }

    fun release() {
        handler.post { tearDown() }
    }

    private fun setUp() {
        display = EGL14.eglGetDisplay(EGL14.EGL_DEFAULT_DISPLAY)
        val version = IntArray(2)
        check(EGL14.eglInitialize(display, version, 0, version, 1))
        val configs = arrayOfNulls<EGLConfig>(1)
        val count = IntArray(1)
        val wanted =
            intArrayOf(
                EGL14.EGL_RED_SIZE,
                8,
                EGL14.EGL_GREEN_SIZE,
                8,
                EGL14.EGL_BLUE_SIZE,
                8,
                EGL14.EGL_ALPHA_SIZE,
                8,
                EGL14.EGL_RENDERABLE_TYPE,
                EGL14.EGL_OPENGL_ES2_BIT,
                EGL14.EGL_SURFACE_TYPE,
                EGL14.EGL_WINDOW_BIT or EGL14.EGL_PBUFFER_BIT,
                EGLExt.EGL_RECORDABLE_ANDROID,
                1,
                EGL14.EGL_NONE,
            )
        check(EGL14.eglChooseConfig(display, wanted, 0, configs, 0, 1, count, 0) && count[0] > 0)
        config = configs[0]
        context =
            EGL14.eglCreateContext(
                display,
                config,
                EGL14.EGL_NO_CONTEXT,
                intArrayOf(EGL14.EGL_CONTEXT_CLIENT_VERSION, 2, EGL14.EGL_NONE),
                0,
            )
        check(context != EGL14.EGL_NO_CONTEXT)
        idle =
            EGL14.eglCreatePbufferSurface(
                display,
                config,
                intArrayOf(EGL14.EGL_WIDTH, 1, EGL14.EGL_HEIGHT, 1, EGL14.EGL_NONE),
                0,
            )
        check(idle != EGL14.EGL_NO_SURFACE)
        check(use(idle))
        program = program()
        GLES20.glUseProgram(program)
        transform = GLES20.glGetUniformLocation(program, "transform")
        val position = GLES20.glGetAttribLocation(program, "position")
        GLES20.glEnableVertexAttribArray(position)
        GLES20.glVertexAttribPointer(position, 2, GLES20.GL_FLOAT, false, 0, QUAD)
        val textures = IntArray(1)
        GLES20.glGenTextures(1, textures, 0)
        texture = textures[0]
        val target = GLES11Ext.GL_TEXTURE_EXTERNAL_OES
        GLES20.glBindTexture(target, texture)
        GLES20.glTexParameteri(target, GLES20.GL_TEXTURE_MIN_FILTER, GLES20.GL_LINEAR)
        GLES20.glTexParameteri(target, GLES20.GL_TEXTURE_MAG_FILTER, GLES20.GL_LINEAR)
        GLES20.glTexParameteri(target, GLES20.GL_TEXTURE_WRAP_S, GLES20.GL_CLAMP_TO_EDGE)
        GLES20.glTexParameteri(target, GLES20.GL_TEXTURE_WRAP_T, GLES20.GL_CLAMP_TO_EDGE)
        val frames = SurfaceTexture(texture)
        frames.setOnFrameAvailableListener({ latch() }, handler)
        input = frames
        inputSurface = Surface(frames)
    }

    private fun program(): Int {
        val program = GLES20.glCreateProgram()
        for ((type, code) in
            listOf(GLES20.GL_VERTEX_SHADER to VERTEX, GLES20.GL_FRAGMENT_SHADER to FRAGMENT)) {
            val shader = GLES20.glCreateShader(type)
            GLES20.glShaderSource(shader, code)
            GLES20.glCompileShader(shader)
            val compiled = IntArray(1)
            GLES20.glGetShaderiv(shader, GLES20.GL_COMPILE_STATUS, compiled, 0)
            check(compiled[0] == GLES20.GL_TRUE) { GLES20.glGetShaderInfoLog(shader) }
            GLES20.glAttachShader(program, shader)
            GLES20.glDeleteShader(shader)
        }
        GLES20.glLinkProgram(program)
        val linked = IntArray(1)
        GLES20.glGetProgramiv(program, GLES20.GL_LINK_STATUS, linked, 0)
        check(linked[0] == GLES20.GL_TRUE) { GLES20.glGetProgramInfoLog(program) }
        return program
    }

    private fun latch(newest: Boolean = false) {
        val frames = input
        val source = source
        val clock = clock
        if (released || frames == null || (outOfSight && frame != null)) return
        try {
            do {
                val before = frames.timestamp
                frames.updateTexImage()
            } while (newest && frames.timestamp != before)
        } catch (_: RuntimeException) {
            return
        }
        if (source == null || clock == null) return
        if (
            encoder != null &&
                lastEncodedNs == Long.MIN_VALUE &&
                frames.timestamp == clock.lastInputNs
        ) {
            return show()
        }
        frames.getTransformMatrix(matrix)
        if (frame?.source !== source || !matrix.contentEquals(lastMatrix)) {
            matrix.copyInto(lastMatrix)
            frame = Frame(FrameGeometry.sensorSampling(Affine.fromColumnMajor(matrix)), source)
        }
        val now = CaptureClock.nowNs()
        val time = clock.stamp(frames.timestamp, now)
        if (holding) {
            val at = beginNs
            if (at != null && (time >= at + settleNs || now >= at + settleNs + STILL_NS)) open()
        } else if (pacer.admit(time) && encode(pacer.after(time))) {
            scheduleHold()
        }
        show()
    }

    private fun repeat() {
        val now = CaptureClock.nowNs()
        if (pacer.holds(now)) encode(now, repeated = true)
    }

    private fun encode(timeNs: Long, repeated: Boolean = false): Boolean {
        val output = encoder ?: return false
        val frame = frame
        if (frame == null || timeNs <= lastEncodedNs) return false
        val startedNs = System.nanoTime()
        val drawn =
            draw(
                frame,
                output.surface,
                output.framing,
                output.target.width,
                output.target.height,
            ) &&
                EGLExt.eglPresentationTimeANDROID(display, output.surface, timeNs) &&
                EGL14.eglSwapBuffers(display, output.surface) &&
                output.relay?.forward() != false
        handingOverNs += System.nanoTime() - startedNs
        if (!drawn) {
            dropEncoder()
            output.target.lost(output.input)
            return false
        }
        lastEncodedNs = timeNs
        pacer.encoded(timeNs, repeated)
        return true
    }

    private fun show() {
        val viewfinder = viewfinder ?: return
        val frame = frame ?: return
        val surface = viewfinder.surface
        val size = viewfinder.size
        EGL14.eglQuerySurface(display, surface, EGL14.EGL_WIDTH, size, 0)
        EGL14.eglQuerySurface(display, surface, EGL14.EGL_HEIGHT, size, 1)
        val shown =
            size[0] > 0 &&
                size[1] > 0 &&
                draw(frame, surface, viewfinder.framing, size[0], size[1]) &&
                EGL14.eglSwapBuffers(display, surface)
        if (!shown) dropViewfinder()
    }

    private fun draw(
        frame: Frame,
        surface: EGLSurface,
        framing: Framing,
        width: Int,
        height: Int,
    ): Boolean {
        if (!use(surface)) return false
        val source = frame.source
        val rotation =
            FrameGeometry.rotation(source.sensorOrientation, source.front, displayRotation)
        GLES20.glViewport(0, 0, width, height)
        GLES20.glUniformMatrix3fv(
            transform,
            1,
            false,
            framing.of(frame, rotation, width, height),
            0,
        )
        GLES20.glDrawArrays(GLES20.GL_TRIANGLE_STRIP, 0, 4)
        return true
    }

    private fun use(surface: EGLSurface): Boolean {
        if (current === surface) return true
        current = null
        if (!EGL14.eglMakeCurrent(display, surface, surface, context)) return false
        current = surface
        return true
    }

    private fun scheduleHold() {
        handler.removeCallbacks(hold)
        handler.postDelayed(hold, pacer.holdDelayMillis(CaptureClock.nowNs()))
    }

    private fun window(surface: Surface): EGLSurface? =
        try {
            EGL14.eglCreateWindowSurface(display, config, surface, intArrayOf(EGL14.EGL_NONE), 0)
                .takeIf { it != EGL14.EGL_NO_SURFACE }
        } catch (_: RuntimeException) {
            null
        }

    private fun output(surface: Surface, target: Target): Output? {
        val width = target.width
        val height = target.height
        val direct = window(surface) ?: return null
        val size = IntArray(2)
        EGL14.eglQuerySurface(display, direct, EGL14.EGL_WIDTH, size, 0)
        EGL14.eglQuerySurface(display, direct, EGL14.EGL_HEIGHT, size, 1)
        if (size[0] == width && size[1] == height) {
            return Output(surface, direct, target, null)
        }
        // Android 10's software H.264 encoder leaves its input surface without a default size, so
        // a window on it comes up 1x1 and the encoder rejects every frame. Frames are then drawn
        // into buffers of the right size and handed to the encoder one by one.
        EGL14.eglDestroySurface(display, direct)
        val relay =
            try {
                Relay(surface, width, height)
            } catch (_: RuntimeException) {
                return null
            }
        val relayed = window(relay.input)
        if (relayed == null) {
            relay.release()
            return null
        }
        return Output(surface, relayed, target, relay)
    }

    private fun dropEncoder() {
        handler.removeCallbacks(hold)
        val output = encoder ?: return
        encoder = null
        destroy(output.surface)
        output.relay?.release()
    }

    private fun dropViewfinder() {
        val surface = viewfinder ?: return
        viewfinder = null
        destroy(surface.surface)
    }

    private fun destroy(surface: EGLSurface) {
        use(idle)
        EGL14.eglDestroySurface(display, surface)
    }

    private fun tearDown() {
        if (released) return
        released = true
        handler.removeCallbacks(beginStill)
        handler.removeCallbacks(backInSight)
        dropEncoder()
        dropViewfinder()
        frame = null
        input?.setOnFrameAvailableListener(null)
        inputSurface?.release()
        input?.release()
        if (display != EGL14.EGL_NO_DISPLAY) {
            if (context != EGL14.EGL_NO_CONTEXT) {
                GLES20.glDeleteTextures(1, intArrayOf(texture), 0)
                GLES20.glDeleteProgram(program)
            }
            EGL14.eglMakeCurrent(
                display,
                EGL14.EGL_NO_SURFACE,
                EGL14.EGL_NO_SURFACE,
                EGL14.EGL_NO_CONTEXT,
            )
            if (idle != EGL14.EGL_NO_SURFACE) EGL14.eglDestroySurface(display, idle)
            if (context != EGL14.EGL_NO_CONTEXT) EGL14.eglDestroyContext(display, context)
            EGL14.eglReleaseThread()
        }
        thread.quitSafely()
    }

    private class Relay(output: Surface, width: Int, height: Int) {
        private val reader =
            ImageReader.newInstance(
                width,
                height,
                PixelFormat.RGBA_8888,
                2,
                HardwareBuffer.USAGE_GPU_COLOR_OUTPUT or HardwareBuffer.USAGE_VIDEO_ENCODE,
            )
        private val writer =
            try {
                ImageWriter.newInstance(output, 2, PixelFormat.RGBA_8888)
            } catch (error: RuntimeException) {
                reader.close()
                throw error
            }

        val input: Surface
            get() = reader.surface

        fun forward(): Boolean =
            try {
                reader.acquireNextImage()?.let(writer::queueInputImage)
                true
            } catch (_: RuntimeException) {
                false
            }

        fun release() {
            reader.close()
            writer.close()
        }
    }

    private companion object {
        const val STILL_NS = 120_000_000L
        const val OPENING_MILLIS = 250L

        val QUAD =
            ByteBuffer.allocateDirect(32)
                .order(ByteOrder.nativeOrder())
                .asFloatBuffer()
                .put(floatArrayOf(0f, 0f, 1f, 0f, 0f, 1f, 1f, 1f))
                .apply { position(0) }

        const val VERTEX =
            """
            attribute vec2 position;
            uniform mat3 transform;
            varying vec2 coordinate;
            void main() {
                gl_Position = vec4(position * 2.0 - 1.0, 0.0, 1.0);
                coordinate = (transform * vec3(position, 1.0)).xy;
            }
            """

        const val FRAGMENT =
            """
            #extension GL_OES_EGL_image_external : require
            #ifdef GL_FRAGMENT_PRECISION_HIGH
            precision highp float;
            #else
            precision mediump float;
            #endif
            uniform samplerExternalOES frame;
            varying vec2 coordinate;
            void main() {
                gl_FragColor = texture2D(frame, coordinate);
            }
            """
    }
}

internal class Affine(
    val a: Float,
    val b: Float,
    val tx: Float,
    val c: Float,
    val d: Float,
    val ty: Float,
) {
    fun x(u: Float, v: Float): Float = a * u + b * v + tx

    fun y(u: Float, v: Float): Float = c * u + d * v + ty

    operator fun times(inner: Affine): Affine =
        Affine(
            a * inner.a + b * inner.c,
            a * inner.b + b * inner.d,
            a * inner.tx + b * inner.ty + tx,
            c * inner.a + d * inner.c,
            c * inner.b + d * inner.d,
            c * inner.tx + d * inner.ty + ty,
        )

    fun columnMajor(): FloatArray = floatArrayOf(a, c, 0f, b, d, 0f, tx, ty, 1f)

    companion object {
        fun fromColumnMajor(matrix: FloatArray): Affine =
            Affine(matrix[0], matrix[4], matrix[12], matrix[1], matrix[5], matrix[13])
    }
}

internal object FrameGeometry {
    fun rotation(sensorOrientation: Int, front: Boolean, displayRotation: Int): Int =
        Math.floorMod(
            if (front) sensorOrientation + displayRotation else sensorOrientation - displayRotation,
            360,
        )

    fun cover(
        sourceWidth: Int,
        sourceHeight: Int,
        rotation: Int,
        outputWidth: Int,
        outputHeight: Int,
        mirrored: Boolean,
    ): Affine {
        val quarter = rotation % 180 != 0
        val uprightWidth = (if (quarter) sourceHeight else sourceWidth).toLong()
        val uprightHeight = (if (quarter) sourceWidth else sourceHeight).toLong()
        val wide = uprightWidth * outputHeight
        val tall = uprightHeight * outputWidth
        val across = min(1f, tall.toFloat() / wide) * if (mirrored) -1 else 1
        val up = min(1f, wide.toFloat() / tall)
        val crop = Affine(across, 0f, (1 - across) / 2, 0f, up, (1 - up) / 2)
        val turn =
            when (rotation) {
                90 -> Affine(0f, -1f, 1f, 1f, 0f, 0f)
                180 -> Affine(-1f, 0f, 1f, 0f, -1f, 1f)
                270 -> Affine(0f, 1f, 0f, -1f, 0f, 1f)
                else -> Affine(1f, 0f, 0f, 0f, 1f, 0f)
            }
        return turn * crop
    }

    fun sensorSampling(surfaceTexture: Affine): Affine {
        val across =
            if (abs(surfaceTexture.a) >= abs(surfaceTexture.b)) surfaceTexture.a
            else surfaceTexture.b
        val down =
            if (abs(surfaceTexture.d) >= abs(surfaceTexture.c)) surfaceTexture.d
            else surfaceTexture.c
        return Affine(
            abs(across),
            0f,
            surfaceTexture.tx + min(across, 0f),
            0f,
            -abs(down),
            surfaceTexture.ty + max(down, 0f),
        )
    }
}
