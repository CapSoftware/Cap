package so.cap.media

import android.graphics.PixelFormat
import android.hardware.HardwareBuffer
import android.media.ImageReader
import android.media.ImageWriter
import android.opengl.EGL14
import android.opengl.EGLConfig
import android.opengl.EGLContext
import android.opengl.EGLExt
import android.opengl.EGLSurface
import android.opengl.GLES20
import android.os.Handler
import android.os.HandlerThread
import android.view.Surface
import java.util.concurrent.Semaphore
import java.util.concurrent.TimeUnit

internal class PatternSurface(surface: Surface, private val width: Int, private val height: Int) {
    private val display = EGL14.eglGetDisplay(EGL14.EGL_DEFAULT_DISPLAY)
    private val context: EGLContext
    private val target: EGLSurface
    private val relay: Relay?

    init {
        val version = IntArray(2)
        check(EGL14.eglInitialize(display, version, 0, version, 1))
        val attributes =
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
                EGLExt.EGL_RECORDABLE_ANDROID,
                1,
                EGL14.EGL_NONE,
            )
        val configs = arrayOfNulls<EGLConfig>(1)
        val count = IntArray(1)
        check(
            EGL14.eglChooseConfig(display, attributes, 0, configs, 0, 1, count, 0) && count[0] > 0
        )
        context =
            EGL14.eglCreateContext(
                display,
                configs[0],
                EGL14.EGL_NO_CONTEXT,
                intArrayOf(EGL14.EGL_CONTEXT_CLIENT_VERSION, 2, EGL14.EGL_NONE),
                0,
            )
        val none = intArrayOf(EGL14.EGL_NONE)
        val direct = EGL14.eglCreateWindowSurface(display, configs[0], surface, none, 0)
        val size = IntArray(1)
        EGL14.eglQuerySurface(display, direct, EGL14.EGL_WIDTH, size, 0)
        // Android 10's software H.264 encoder leaves its input surface without a default size, so
        // an EGL window on it comes up 1x1 and the encoder rejects every frame. Buffers of the
        // right size are drawn into an ImageReader and handed on instead.
        if (size[0] == width) {
            relay = null
            target = direct
        } else {
            EGL14.eglDestroySurface(display, direct)
            relay = Relay(surface, width, height)
            target = EGL14.eglCreateWindowSurface(display, configs[0], relay.input, none, 0)
        }
        check(EGL14.eglMakeCurrent(display, target, target, context))
    }

    fun draw(frame: Int, presentationTimeNs: Long, bright: Boolean = false) {
        GLES20.glViewport(0, 0, width, height)
        GLES20.glDisable(GLES20.GL_SCISSOR_TEST)
        if (bright) GLES20.glClearColor(0.85f, 0.9f, 0.85f, 1f)
        else GLES20.glClearColor(0.08f, 0.1f, 0.28f, 1f)
        GLES20.glClear(GLES20.GL_COLOR_BUFFER_BIT)
        GLES20.glEnable(GLES20.GL_SCISSOR_TEST)
        val bar = width / 8
        GLES20.glScissor((frame * 6) % (width - bar), 0, bar, height)
        GLES20.glClearColor(1f, 0.8f, 0f, 1f)
        GLES20.glClear(GLES20.GL_COLOR_BUFFER_BIT)
        val block = height / 10
        GLES20.glScissor(0, (frame * 10) % (height - block), width / 3, block)
        GLES20.glClearColor(0.9f, 0.1f, 0.2f, 1f)
        GLES20.glClear(GLES20.GL_COLOR_BUFFER_BIT)
        EGLExt.eglPresentationTimeANDROID(display, target, presentationTimeNs)
        check(EGL14.eglSwapBuffers(display, target))
        relay?.awaitForwarded()
    }

    fun release() {
        EGL14.eglMakeCurrent(
            display,
            EGL14.EGL_NO_SURFACE,
            EGL14.EGL_NO_SURFACE,
            EGL14.EGL_NO_CONTEXT,
        )
        EGL14.eglDestroySurface(display, target)
        EGL14.eglDestroyContext(display, context)
        relay?.release()
    }

    private class Relay(output: Surface, width: Int, height: Int) {
        private val thread = HandlerThread("pattern-relay").apply { start() }
        private val forwarded = Semaphore(0)
        private val reader =
            ImageReader.newInstance(
                width,
                height,
                PixelFormat.RGBA_8888,
                2,
                HardwareBuffer.USAGE_GPU_COLOR_OUTPUT or HardwareBuffer.USAGE_VIDEO_ENCODE,
            )
        private val writer = ImageWriter.newInstance(output, 2, PixelFormat.RGBA_8888)

        val input: Surface
            get() = reader.surface

        init {
            reader.setOnImageAvailableListener(
                { source ->
                    writer.queueInputImage(source.acquireNextImage())
                    forwarded.release()
                },
                Handler(thread.looper),
            )
        }

        fun awaitForwarded() {
            check(forwarded.tryAcquire(30, TimeUnit.SECONDS))
        }

        fun release() {
            reader.close()
            writer.close()
            thread.quitSafely()
        }
    }
}
