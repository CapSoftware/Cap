package so.cap.mobile.features.studio

import android.graphics.Bitmap
import android.graphics.Rect
import android.media.Image
import android.opengl.EGL14
import android.opengl.EGLConfig
import android.opengl.EGLContext
import android.opengl.EGLDisplay
import android.opengl.EGLExt
import android.opengl.EGLSurface
import android.opengl.GLES11Ext
import android.opengl.GLES20
import android.opengl.GLUtils
import android.opengl.Matrix
import android.view.Surface
import java.io.Closeable
import java.nio.ByteBuffer
import java.nio.ByteOrder
import so.cap.kit.ExportFrame
import so.cap.kit.Rgb
import so.cap.kit.StudioMotion
import so.cap.kit.StudioRect
import so.cap.kit.YuvMatrix

/**
 * Something drawn over the recorded picture, in its own pixels, before it is placed, zoomed and
 * blurred. Made and used on the export's GL thread, so its programs can be fields.
 */
internal interface PictureEffect {
    /** Whether there is anything to draw on [shot]. */
    fun active(shot: ExportFrame): Boolean

    /**
     * Draws the whole result into the bound framebuffer. [picture] is an upright 2D texture of
     * [width] by [height] pixels.
     */
    fun draw(picture: Int, width: Int, height: Int, shot: ExportFrame)

    fun release()
}

/**
 * A texture and how to read it: [matrix] turns a point of the picture, from its top left, into one
 * of the texture.
 */
internal class Picture(
    val texture: Int,
    val width: Int,
    val height: Int,
    val external: Boolean,
    val matrix: FloatArray,
    /** Set when the texture holds only a video's brightness. */
    val chroma: Chroma? = null,
)

/** The colour of a picture that is still in its video's own numbers. */
internal class Chroma(
    val blue: Int,
    val red: Int,
    /** As [Picture.matrix], for these two textures. */
    val matrix: FloatArray,
    val conversion: YuvMatrix,
)

/** Textures that hold a decoded picture as the decoder's own numbers, unconverted. */
internal class YuvTextures {
    private val textures = List(3) { texture(GLES20.GL_TEXTURE_2D) }
    private val sizes = arrayOfNulls<Pair<Int, Int>>(3)
    private val copies = arrayOfNulls<ByteBuffer>(3)

    /** Takes in [image], which has to be turned by [turned] degrees to be upright. */
    fun upload(image: Image, turned: Int, conversion: YuvMatrix): Picture {
        val planes = image.planes
        val across = IntArray(3) { planes[it].rowStride / planes[it].pixelStride }
        GLES20.glPixelStorei(GLES20.GL_UNPACK_ALIGNMENT, 1)
        for (index in 0..2) {
            val down = if (index == 0) image.height else image.height / 2
            upload(index, planes[index], across[index], down)
        }
        val crop = image.cropRect
        val upright =
            if (turned % 180 == 0) crop.width() to crop.height() else crop.height() to crop.width()
        return Picture(
            textures[0],
            upright.first,
            upright.second,
            external = false,
            matrix = within(crop, across[0], image.height, turned),
            Chroma(
                textures[1],
                textures[2],
                within(crop, across[1] * 2, image.height / 2 * 2, turned),
                conversion,
            ),
        )
    }

    /** Two bytes a pixel mean another plane is woven in, which the shader leaves out. */
    private fun upload(index: Int, plane: Image.Plane, across: Int, down: Int) {
        val kind = if (plane.pixelStride == 1) GLES20.GL_LUMINANCE else GLES20.GL_LUMINANCE_ALPHA
        GLES20.glBindTexture(GLES20.GL_TEXTURE_2D, textures[index])
        if (sizes[index] != across to down) {
            sizes[index] = across to down
            GLES20.glTexImage2D(
                GLES20.GL_TEXTURE_2D,
                0,
                kind,
                across,
                down,
                0,
                kind,
                GLES20.GL_UNSIGNED_BYTE,
                null,
            )
        }
        val data = plane.buffer.duplicate()
        data.rewind()
        val bytes = plane.rowStride * down
        val copy = copies[index]?.takeIf { it.capacity() == bytes }
        // A decoder's own memory isn't always there for the graphics chip, and its last row stops
        // at
        // its last pixel, short of a whole one.
        val whole = copy ?: ByteBuffer.allocateDirect(bytes).also { copies[index] = it }
        whole.clear()
        whole.put(data.limit(minOf(data.limit(), bytes)) as ByteBuffer)
        whole.rewind()
        GLES20.glTexSubImage2D(
            GLES20.GL_TEXTURE_2D,
            0,
            0,
            0,
            across,
            down,
            kind,
            GLES20.GL_UNSIGNED_BYTE,
            whole,
        )
    }

    /** From a point of the upright picture to one of a texture [across] by [down]. */
    private fun within(crop: Rect, across: Int, down: Int, turned: Int): FloatArray =
        FloatArray(16).also {
            Matrix.setIdentityM(it, 0)
            Matrix.translateM(it, 0, crop.left / across.toFloat(), crop.top / down.toFloat(), 0f)
            Matrix.scaleM(
                it,
                0,
                crop.width() / across.toFloat(),
                crop.height() / down.toFloat(),
                1f,
            )
            Matrix.translateM(it, 0, 0.5f, 0.5f, 0f)
            Matrix.rotateM(it, 0, -turned.toFloat(), 0f, 0f, 1f)
            Matrix.translateM(it, 0, -0.5f, -0.5f, 0f)
        }
}

internal class Mask(val rect: StudioRect, val radius: Double)

/** An off-screen picture that can be drawn into and then read back. */
internal class Buffer(val width: Int, val height: Int) {
    private val texture = texture(GLES20.GL_TEXTURE_2D)
    val framebuffer: Int

    val picture = Picture(texture, width, height, external = false, matrix = UPRIGHT)

    init {
        GLES20.glTexImage2D(
            GLES20.GL_TEXTURE_2D,
            0,
            GLES20.GL_RGBA,
            width,
            height,
            0,
            GLES20.GL_RGBA,
            GLES20.GL_UNSIGNED_BYTE,
            null,
        )
        val ids = IntArray(1)
        GLES20.glGenFramebuffers(1, ids, 0)
        framebuffer = ids[0]
        GLES20.glBindFramebuffer(GLES20.GL_FRAMEBUFFER, framebuffer)
        GLES20.glFramebufferTexture2D(
            GLES20.GL_FRAMEBUFFER,
            GLES20.GL_COLOR_ATTACHMENT0,
            GLES20.GL_TEXTURE_2D,
            texture,
            0,
        )
        check(
            GLES20.glCheckFramebufferStatus(GLES20.GL_FRAMEBUFFER) == GLES20.GL_FRAMEBUFFER_COMPLETE
        ) {
            "No framebuffer of $width x $height"
        }
        GLES20.glBindFramebuffer(GLES20.GL_FRAMEBUFFER, 0)
    }
}

/**
 * Draws pictures straight into an encoder's surface. Everything is placed in output pixels from the
 * top left, and only what an edit uses costs a pass.
 */
internal class ExportCanvas : Closeable {
    private val display: EGLDisplay = EGL14.eglGetDisplay(EGL14.EGL_DEFAULT_DISPLAY)
    private val config: EGLConfig
    private val context: EGLContext
    private val idle: EGLSurface
    private var output: EGLSurface = EGL14.EGL_NO_SURFACE
    private var width = 0
    private var height = 0
    private val external by lazy { PictureProgram(EXTERNAL) }
    private val flat by lazy { PictureProgram(FLAT) }
    private val yuv by lazy { PictureProgram(YUV) }
    private val blur by lazy { BlurProgram() }

    init {
        check(EGL14.eglInitialize(display, IntArray(1), 0, IntArray(1), 0)) { "No EGL display" }
        val configs = arrayOfNulls<EGLConfig>(1)
        val found = IntArray(1)
        EGL14.eglChooseConfig(
            display,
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
            ),
            0,
            configs,
            0,
            1,
            found,
            0,
        )
        config = checkNotNull(configs[0].takeIf { found[0] > 0 }) { "No EGL configuration" }
        context =
            EGL14.eglCreateContext(
                display,
                config,
                EGL14.EGL_NO_CONTEXT,
                intArrayOf(EGL14.EGL_CONTEXT_CLIENT_VERSION, 2, EGL14.EGL_NONE),
                0,
            )
        check(context != EGL14.EGL_NO_CONTEXT) { "No EGL context" }
        idle =
            EGL14.eglCreatePbufferSurface(
                display,
                config,
                intArrayOf(EGL14.EGL_WIDTH, 1, EGL14.EGL_HEIGHT, 1, EGL14.EGL_NONE),
                0,
            )
        use(idle)
    }

    private fun use(surface: EGLSurface) {
        check(EGL14.eglMakeCurrent(display, surface, surface, context)) {
            "EGL error ${EGL14.eglGetError()}"
        }
    }

    /** Draws into [surface] from now on. */
    fun attach(surface: Surface, width: Int, height: Int) {
        detach()
        output =
            EGL14.eglCreateWindowSurface(display, config, surface, intArrayOf(EGL14.EGL_NONE), 0)
        check(output != EGL14.EGL_NO_SURFACE) { "EGL error ${EGL14.eglGetError()}" }
        use(output)
        this.width = width
        this.height = height
    }

    fun detach() {
        if (output == EGL14.EGL_NO_SURFACE) return
        use(idle)
        EGL14.eglDestroySurface(display, output)
        output = EGL14.EGL_NO_SURFACE
    }

    /** Hands the picture to the encoder. Blocks while the encoder is behind. */
    fun show(timeUs: Long) {
        EGLExt.eglPresentationTimeANDROID(display, output, timeUs * 1_000)
        check(EGL14.eglSwapBuffers(display, output)) { "EGL error ${EGL14.eglGetError()}" }
    }

    fun externalTexture(): Int = texture(GLES11Ext.GL_TEXTURE_EXTERNAL_OES)

    /** Fills [at] with one colour, in whole pixels of the encoder's surface. */
    fun fill(at: Rect, color: Rgb) {
        GLES20.glEnable(GLES20.GL_SCISSOR_TEST)
        GLES20.glScissor(at.left, height - at.bottom, at.width(), at.height())
        GLES20.glClearColor(color.red / 255f, color.green / 255f, color.blue / 255f, 1f)
        GLES20.glClear(GLES20.GL_COLOR_BUFFER_BIT)
        GLES20.glDisable(GLES20.GL_SCISSOR_TEST)
    }

    /** The colours in [buffer], a row at a time from the top. */
    fun read(buffer: Buffer): List<Rgb> {
        val pixels = ByteBuffer.allocateDirect(buffer.width * buffer.height * 4)
        GLES20.glBindFramebuffer(GLES20.GL_FRAMEBUFFER, buffer.framebuffer)
        GLES20.glReadPixels(
            0,
            0,
            buffer.width,
            buffer.height,
            GLES20.GL_RGBA,
            GLES20.GL_UNSIGNED_BYTE,
            pixels,
        )
        return (buffer.height - 1 downTo 0).flatMap { row ->
            (0 until buffer.width).map { column ->
                val at = (row * buffer.width + column) * 4
                fun byte(channel: Int) = pixels.get(at + channel).toInt() and 0xFF
                Rgb(byte(0), byte(1), byte(2))
            }
        }
    }

    fun upload(bitmap: Bitmap): Picture {
        val id = texture(GLES20.GL_TEXTURE_2D)
        GLUtils.texImage2D(GLES20.GL_TEXTURE_2D, 0, bitmap, 0)
        return Picture(id, bitmap.width, bitmap.height, external = false, matrix = FROM_BITMAP)
    }

    fun replace(picture: Picture, bitmap: Bitmap) {
        GLES20.glBindTexture(GLES20.GL_TEXTURE_2D, picture.texture)
        GLUtils.texSubImage2D(GLES20.GL_TEXTURE_2D, 0, 0, 0, bitmap)
    }

    /** Starts a new picture in [buffer], or in the encoder's surface. */
    fun begin(buffer: Buffer? = null) {
        GLES20.glBindFramebuffer(GLES20.GL_FRAMEBUFFER, buffer?.framebuffer ?: 0)
        GLES20.glViewport(0, 0, buffer?.width ?: width, buffer?.height ?: height)
        GLES20.glClearColor(0f, 0f, 0f, 1f)
        GLES20.glClear(GLES20.GL_COLOR_BUFFER_BIT)
    }

    /**
     * Draws the part [crop] of [picture], in fractions, at [at] of a picture [across] by [down]
     * pixels large. Pictures drawn smaller than they are get four readings a pixel, which keeps
     * thin strokes of text whole.
     */
    fun draw(
        picture: Picture,
        at: StudioRect,
        across: Int = width,
        down: Int = height,
        crop: StudioRect = WHOLE,
        mirrored: Boolean = false,
        mask: Mask? = null,
        opaque: Boolean = false,
    ) {
        val program =
            when {
                picture.external -> external
                picture.chroma != null -> yuv
                else -> flat
            }
        program.draw(picture, at, across, down, crop, mirrored, mask, opaque)
    }

    fun drawBlurred(picture: Picture, motion: StudioMotion) = blur.draw(picture, motion)

    override fun close() {
        detach()
        EGL14.eglMakeCurrent(
            display,
            EGL14.EGL_NO_SURFACE,
            EGL14.EGL_NO_SURFACE,
            EGL14.EGL_NO_CONTEXT,
        )
        EGL14.eglDestroySurface(display, idle)
        EGL14.eglDestroyContext(display, context)
        EGL14.eglReleaseThread()
    }
}

internal val WHOLE = StudioRect(0.0, 0.0, 1.0, 1.0)

private val FROM_BITMAP = FloatArray(16).also { Matrix.setIdentityM(it, 0) }

/** Textures that were drawn into, like decoded ones, start at the bottom. */
private val UPRIGHT =
    FloatArray(16).also {
        Matrix.setIdentityM(it, 0)
        Matrix.translateM(it, 0, 0f, 1f, 0f)
        Matrix.scaleM(it, 0, 1f, -1f, 1f)
    }

/**
 * Turns a decoder's own matrix, which counts from the bottom, into one that counts from the top.
 */
internal fun fromTop(matrix: FloatArray): FloatArray =
    FloatArray(16).also { Matrix.multiplyMM(it, 0, matrix, 0, UPRIGHT, 0) }

private fun texture(target: Int): Int {
    val ids = IntArray(1)
    GLES20.glGenTextures(1, ids, 0)
    GLES20.glBindTexture(target, ids[0])
    GLES20.glTexParameteri(target, GLES20.GL_TEXTURE_MIN_FILTER, GLES20.GL_LINEAR)
    GLES20.glTexParameteri(target, GLES20.GL_TEXTURE_MAG_FILTER, GLES20.GL_LINEAR)
    GLES20.glTexParameteri(target, GLES20.GL_TEXTURE_WRAP_S, GLES20.GL_CLAMP_TO_EDGE)
    GLES20.glTexParameteri(target, GLES20.GL_TEXTURE_WRAP_T, GLES20.GL_CLAMP_TO_EDGE)
    return ids[0]
}

private open class Program(vertex: String, fragment: String) {
    protected val id = GLES20.glCreateProgram()

    init {
        for ((type, code) in
            listOf(GLES20.GL_VERTEX_SHADER to vertex, GLES20.GL_FRAGMENT_SHADER to fragment)) {
            val shader = GLES20.glCreateShader(type)
            GLES20.glShaderSource(shader, code)
            GLES20.glCompileShader(shader)
            GLES20.glAttachShader(id, shader)
            GLES20.glDeleteShader(shader)
        }
        GLES20.glBindAttribLocation(id, 0, "aCorner")
        GLES20.glLinkProgram(id)
        val linked = IntArray(1)
        GLES20.glGetProgramiv(id, GLES20.GL_LINK_STATUS, linked, 0)
        check(linked[0] == GLES20.GL_TRUE) { GLES20.glGetProgramInfoLog(id) }
    }

    protected fun uniform(name: String) = GLES20.glGetUniformLocation(id, name)

    protected fun drawCorners() {
        GLES20.glBindBuffer(GLES20.GL_ARRAY_BUFFER, 0)
        GLES20.glEnableVertexAttribArray(0)
        GLES20.glVertexAttribPointer(0, 2, GLES20.GL_FLOAT, false, 0, CORNERS)
        GLES20.glDrawArrays(GLES20.GL_TRIANGLE_STRIP, 0, 4)
        val error = GLES20.glGetError()
        check(error == GLES20.GL_NO_ERROR) { "GL error $error" }
    }

    private companion object {
        val CORNERS: java.nio.FloatBuffer =
            ByteBuffer.allocateDirect(32)
                .order(ByteOrder.nativeOrder())
                .asFloatBuffer()
                .put(floatArrayOf(0f, 0f, 1f, 0f, 0f, 1f, 1f, 1f))
                .rewind() as java.nio.FloatBuffer
    }
}

private class PictureProgram(source: String) : Program(PLACE, source + PICTURE) {
    private val place = uniform("uPlace")
    private val size = uniform("uSize")
    private val crop = uniform("uCrop")
    private val matrix = uniform("uMatrix")
    private val inside = uniform("uInside")
    private val spread = uniform("uSpread")
    private val mask = uniform("uMask")
    private val radius = uniform("uRadius")
    private val blue = uniform("uBlue")
    private val red = uniform("uRed")
    private val chroma = uniform("uChroma")
    private val columns = uniform("uColumns")
    private val zero = uniform("uZero")

    fun draw(
        picture: Picture,
        at: StudioRect,
        across: Int,
        down: Int,
        part: StudioRect,
        mirrored: Boolean,
        rounded: Mask?,
        opaque: Boolean,
    ) {
        GLES20.glUseProgram(id)
        picture.chroma?.let(::use)
        GLES20.glActiveTexture(GLES20.GL_TEXTURE0)
        GLES20.glBindTexture(
            if (picture.external) GLES11Ext.GL_TEXTURE_EXTERNAL_OES else GLES20.GL_TEXTURE_2D,
            picture.texture,
        )
        GLES20.glUniformMatrix4fv(matrix, 1, false, picture.matrix, 0)
        GLES20.glUniform4f(
            place,
            at.x.toFloat(),
            at.y.toFloat(),
            at.width.toFloat(),
            at.height.toFloat(),
        )
        GLES20.glUniform2f(size, across.toFloat(), down.toFloat())
        val left = if (mirrored) part.right else part.x
        val wide = if (mirrored) -part.width else part.width
        GLES20.glUniform4f(
            crop,
            left.toFloat(),
            part.y.toFloat(),
            wide.toFloat(),
            part.height.toFloat(),
        )
        GLES20.glUniform2f(inside, 0.5f / picture.width, 0.5f / picture.height)
        val stepX = part.width / at.width
        val stepY = part.height / at.height
        val shrinks = stepX * picture.width > SHRINKS || stepY * picture.height > SHRINKS
        GLES20.glUniform2f(
            spread,
            if (shrinks) (stepX / 4).toFloat() else 0f,
            if (shrinks) (stepY / 4).toFloat() else 0f,
        )
        if (rounded == null) {
            GLES20.glUniform1f(radius, -1f)
        } else {
            val rect = rounded.rect
            GLES20.glUniform1f(radius, rounded.radius.toFloat())
            GLES20.glUniform4f(
                mask,
                (rect.x + rect.width / 2).toFloat(),
                (rect.y + rect.height / 2).toFloat(),
                (rect.width / 2).toFloat(),
                (rect.height / 2).toFloat(),
            )
        }
        if (opaque) GLES20.glDisable(GLES20.GL_BLEND)
        else {
            GLES20.glEnable(GLES20.GL_BLEND)
            GLES20.glBlendFunc(GLES20.GL_ONE, GLES20.GL_ONE_MINUS_SRC_ALPHA)
        }
        drawCorners()
    }

    private fun use(colour: Chroma) {
        for ((unit, plane) in listOf(blue to colour.blue, red to colour.red).withIndex()) {
            GLES20.glActiveTexture(GLES20.GL_TEXTURE1 + unit)
            GLES20.glBindTexture(GLES20.GL_TEXTURE_2D, plane.second)
            GLES20.glUniform1i(plane.first, 1 + unit)
        }
        GLES20.glUniformMatrix4fv(chroma, 1, false, colour.matrix, 0)
        GLES20.glUniformMatrix3fv(columns, 1, false, colour.conversion.columns, 0)
        GLES20.glUniform3fv(zero, 1, colour.conversion.zero, 0)
    }

    private companion object {
        const val SHRINKS = 1.05
    }
}

/** Smears a finished picture along the way it moved since the last thirtieth of a second. */
private class BlurProgram : Program(FULL, HIGH_PRECISION + BLUR) {
    private val scale = uniform("uScale")
    private val shift = uniform("uShift")

    fun draw(picture: Picture, motion: StudioMotion) {
        GLES20.glUseProgram(id)
        GLES20.glActiveTexture(GLES20.GL_TEXTURE0)
        GLES20.glBindTexture(GLES20.GL_TEXTURE_2D, picture.texture)
        GLES20.glUniform1f(scale, motion.scale.toFloat())
        GLES20.glUniform2f(shift, motion.x.toFloat(), motion.y.toFloat())
        GLES20.glDisable(GLES20.GL_BLEND)
        drawCorners()
    }
}

private const val PLACE =
    """
attribute vec2 aCorner;
uniform vec4 uPlace;
uniform vec2 uSize;
uniform vec4 uCrop;
varying vec2 vPoint;
varying vec2 vPixel;
void main() {
  vPixel = uPlace.xy + aCorner * uPlace.zw;
  vPoint = uCrop.xy + aCorner * uCrop.zw;
  vec2 at = vPixel / uSize * 2.0 - 1.0;
  gl_Position = vec4(at.x, -at.y, 0.0, 1.0);
}
"""

private const val FULL =
    """
attribute vec2 aCorner;
varying vec2 vPoint;
void main() {
  vPoint = aCorner;
  gl_Position = vec4(aCorner * 2.0 - 1.0, 0.0, 1.0);
}
"""

private const val HIGH_PRECISION =
    """
#ifdef GL_FRAGMENT_PRECISION_HIGH
precision highp float;
#else
precision mediump float;
#endif
"""

private const val CONVERTED =
    """
uniform mat4 uMatrix;
uniform vec2 uInside;
vec4 read(vec2 point) {
  return texture2D(uPicture, (uMatrix * vec4(clamp(point, uInside, 1.0 - uInside), 0.0, 1.0)).xy);
}
"""

private const val EXTERNAL =
    """#extension GL_OES_EGL_image_external : require
$HIGH_PRECISION
uniform samplerExternalOES uPicture;
$CONVERTED
"""

private const val FLAT =
    """$HIGH_PRECISION
uniform sampler2D uPicture;
$CONVERTED
"""

private const val YUV =
    """$HIGH_PRECISION
uniform sampler2D uPicture;
uniform sampler2D uBlue;
uniform sampler2D uRed;
uniform mat4 uMatrix;
uniform mat4 uChroma;
uniform vec2 uInside;
uniform mat3 uColumns;
uniform vec3 uZero;
vec4 read(vec2 point) {
  vec2 light = (uMatrix * vec4(clamp(point, uInside, 1.0 - uInside), 0.0, 1.0)).xy;
  vec2 color = (uChroma * vec4(clamp(point, 2.0 * uInside, 1.0 - 2.0 * uInside), 0.0, 1.0)).xy;
  vec3 numbers =
      vec3(texture2D(uPicture, light).r, texture2D(uBlue, color).r, texture2D(uRed, color).r);
  return vec4(clamp(uColumns * (numbers - uZero), 0.0, 1.0), 1.0);
}
"""

private const val PICTURE =
    """
uniform vec2 uSpread;
uniform vec4 uMask;
uniform float uRadius;
varying vec2 vPoint;
varying vec2 vPixel;
void main() {
  vec4 color;
  if (uSpread.x > 0.0) {
    color = 0.25 * (read(vPoint - uSpread) + read(vPoint + uSpread) +
        read(vPoint + vec2(uSpread.x, -uSpread.y)) + read(vPoint + vec2(-uSpread.x, uSpread.y)));
  } else {
    color = read(vPoint);
  }
  if (uRadius >= 0.0) {
    vec2 inset = abs(vPixel - uMask.xy) - (uMask.zw - vec2(uRadius));
    float away = length(max(inset, 0.0)) + min(max(inset.x, inset.y), 0.0) - uRadius;
    color *= clamp(0.5 - away, 0.0, 1.0);
  }
  gl_FragColor = color;
}
"""

private const val BLUR =
    """
uniform sampler2D uPicture;
uniform float uScale;
uniform vec2 uShift;
varying vec2 vPoint;
void main() {
  vec2 point = vec2(vPoint.x, 1.0 - vPoint.y);
  vec2 shift = point * uScale + uShift;
  shift.y = -shift.y;
  if (length(shift) < 0.0005) {
    gl_FragColor = texture2D(uPicture, vPoint);
    return;
  }
  vec4 sum = vec4(0.0);
  for (int tap = 0; tap < 12; tap++) {
    sum += texture2D(uPicture, vPoint + shift * (float(tap) / 11.0 - 0.5));
  }
  gl_FragColor = sum / 12.0;
}
"""
