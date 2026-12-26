package so.cap.mobile.features.studio

import android.graphics.Bitmap
import android.opengl.GLES20
import android.util.Log
import androidx.annotation.OptIn
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.core.graphics.createBitmap
import androidx.media3.common.util.GlUtil
import androidx.media3.common.util.UnstableApi
import java.io.Closeable
import java.nio.ByteBuffer
import java.util.concurrent.Executors
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.asCoroutineDispatcher
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import so.cap.kit.HiddenArea
import so.cap.kit.HideCover
import so.cap.kit.Hiding

/**
 * A decoded frame of the recording and the recorded moment it shows. [image] can be read, [drawn]
 * is the same picture already in the graphics memory, so that showing it costs a frame nothing.
 */
class StillFrame(val image: ImageBitmap, val time: Double) {
    val drawn: ImageBitmap = image.uploaded()
}

/** Copies a picture to where it is drawn from. Slow, so not for the main thread. */
internal fun ImageBitmap.uploaded(): ImageBitmap =
    asAndroidBitmap().copy(Bitmap.Config.HARDWARE, false)?.asImageBitmap() ?: this

/**
 * The paused picture with its private areas covered by the same shader the export uses. [shown]
 * only ever holds a covered picture: while a new one is being drawn the last one stays.
 */
@OptIn(UnstableApi::class)
class HideStills(scope: CoroutineScope, first: StillFrame?, areas: List<HiddenArea>) {
    var shown: ImageBitmap? by mutableStateOf(first?.takeIf { it.covers(areas).isEmpty() }?.drawn)
        private set

    /** What is covered in [shown], which can be a moment behind what a finger has asked for. */
    var painted: List<HideCover> by mutableStateOf(emptyList())
        private set

    private class Request(val still: StillFrame, val covers: List<HideCover>)

    private val requests = Channel<Request>(Channel.CONFLATED)
    private var generation = 0

    init {
        scope.launch {
            val thread = Executors.newSingleThreadExecutor().asCoroutineDispatcher()
            var painter: StillPainter? = null
            try {
                for (request in requests) {
                    val asked = generation
                    val picture =
                        withContext(thread) {
                            try {
                                val open = painter ?: StillPainter().also { painter = it }
                                open.paint(request.still.image.asAndroidBitmap(), request.covers)
                            } catch (failure: GlUtil.GlException) {
                                Log.w(TAG, "The paused picture could not be covered", failure)
                                null
                            }
                        }
                    if (asked != generation) continue
                    shown = picture?.asImageBitmap()
                    painted = if (picture == null) emptyList() else request.covers
                }
            } finally {
                withContext(NonCancellable + thread) { painter?.close() }
                thread.close()
            }
        }
    }

    fun show(still: StillFrame?, areas: List<HiddenArea>) {
        val covers = still?.covers(areas).orEmpty()
        if (still != null && covers.isNotEmpty()) {
            requests.trySend(Request(still, covers))
            return
        }
        generation++
        requests.tryReceive()
        shown = still?.drawn
        painted = emptyList()
    }

    private fun StillFrame.covers(areas: List<HiddenArea>) = Hiding.covers(areas, time, time)

    private companion object {
        const val TAG = "HideStills"
    }
}

/** Belongs to the one thread it is made on. */
@OptIn(UnstableApi::class)
internal class StillPainter(shaders: () -> HideShader = ::HideShader) : Closeable {
    private val display = GlUtil.getDefaultEglDisplay()
    private val context = GlUtil.createEglContext(display)
    private val surface = GlUtil.createFocusedPlaceholderEglSurface(context, display)
    private val shader = shaders()
    private val texture = GlUtil.generateTexture()
    private var source: Bitmap? = null
    private var target = 0
    private var framebuffer = 0
    private var width = 0
    private var height = 0
    private var pixels = ByteBuffer.allocateDirect(0)

    // Compose may still be drawing the last picture while the next one is painted.
    private var pictures = emptyList<Bitmap>()
    private var next = 0

    fun paint(still: Bitmap, covers: List<HideCover>): Bitmap {
        if (still.width != width || still.height != height) resize(still.width, still.height)
        if (still !== source) {
            GlUtil.setTexture(texture, still)
            source = still
        }
        GLES20.glBindFramebuffer(GLES20.GL_FRAMEBUFFER, framebuffer)
        GLES20.glViewport(0, 0, width, height)
        shader.draw(texture, width, height, true, covers)
        pixels.rewind()
        GLES20.glReadPixels(
            0,
            0,
            width,
            height,
            GLES20.GL_RGBA,
            GLES20.GL_UNSIGNED_BYTE,
            pixels,
        )
        GlUtil.checkGlError()
        val picture = pictures[next]
        next = (next + 1) % pictures.size
        picture.copyPixelsFromBuffer(pixels)
        return picture
    }

    private fun resize(nextWidth: Int, nextHeight: Int) {
        forgetTarget()
        width = nextWidth
        height = nextHeight
        target = GlUtil.createTexture(width, height, false)
        framebuffer = GlUtil.createFboForTexture(target)
        pixels = ByteBuffer.allocateDirect(width * height * 4)
        pictures = List(PICTURES) { createBitmap(width, height) }
        next = 0
    }

    private fun forgetTarget() {
        if (framebuffer == 0) return
        GlUtil.deleteFbo(framebuffer)
        GlUtil.deleteTexture(target)
        framebuffer = 0
    }

    override fun close() {
        try {
            shader.release()
            GlUtil.deleteTexture(texture)
            forgetTarget()
            GlUtil.destroyEglSurface(display, surface)
        } finally {
            GlUtil.destroyEglContext(display, context)
        }
    }

    private companion object {
        const val PICTURES = 3
    }
}
