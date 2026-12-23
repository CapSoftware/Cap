package so.cap.mobile.features.studio

import android.opengl.GLES20
import androidx.annotation.OptIn
import androidx.media3.common.util.GlProgram
import androidx.media3.common.util.GlUtil
import androidx.media3.common.util.UnstableApi
import java.nio.ByteBuffer
import java.security.SecureRandom
import kotlin.math.max
import kotlin.math.min
import kotlin.math.roundToInt
import so.cap.kit.HideCover
import so.cap.kit.HideStyle

/**
 * Covers parts of a picture for good. Each area is first averaged into cells several letters wide,
 * and every cell is pulled towards the rest and nudged by noise that is never saved, then the blur or mosaic is drawn from
 * those few numbers alone, so nothing finer reaches the output to be sharpened back. The cells are
 * fixed to the area, not the picture, or a scrolling page would sample the same text many times.
 *
 * All calls belong on one GL thread. The target is whatever framebuffer is bound.
 */
@OptIn(UnstableApi::class)
internal class HideShader(secret: ByteArray = NOISE) {
    private val copy = program(COPY)
    private val cells = program(CELLS)
    private val cover = program(COVER)
    private val cellTexture = texture(CELL_LIMIT, null)
    private val cellTarget = GlUtil.createFboForTexture(cellTexture)
    private val noise = texture(CELL_LIMIT, secret)
    private val restored = IntArray(1)

    /**
     * [topDown] says the texture's first row is the top of the picture, as in an Android bitmap.
     */
    fun draw(texture: Int, width: Int, height: Int, topDown: Boolean, covers: List<HideCover>) {
        GLES20.glGetIntegerv(GLES20.GL_FRAMEBUFFER_BINDING, restored, 0)
        val target = restored[0]
        GLES20.glDisable(GLES20.GL_BLEND)
        GLES20.glDisable(GLES20.GL_SCISSOR_TEST)
        copy.use()
        copy.setSamplerTexIdUniform("uPicture", texture, 0)
        copy.bindAttributesAndUniforms()
        GLES20.glDrawArrays(GLES20.GL_TRIANGLE_STRIP, 0, 4)
        for (item in covers) cover(texture, target, width, height, topDown, item)
        GLES20.glDisable(GLES20.GL_BLEND)
        GLES20.glDisable(GLES20.GL_SCISSOR_TEST)
        GlUtil.checkGlError()
    }

    private fun cover(
        texture: Int,
        target: Int,
        width: Int,
        height: Int,
        topDown: Boolean,
        item: HideCover,
    ) {
        val short = min(width, height)
        val pad = max(2f, short * PAD)
        val left = (item.box.x * width).toFloat() - pad
        val right = (item.box.right * width).toFloat() + pad
        val upper = (item.box.y * height).toFloat() - pad
        val lower = (item.box.bottom * height).toFloat() + pad
        val near = if (topDown) upper else height - lower
        val far = if (topDown) lower else height - upper
        val cell = max(short * CELL, min(right - left, far - near) / CELLS_ACROSS)
        val columns = ((right - left) / cell).roundToInt().coerceIn(1, CELL_LIMIT)
        val rows = ((far - near) / cell).roundToInt().coerceIn(1, CELL_LIMIT)
        val area =
            floatArrayOf(
                left / width,
                near / height,
                (right - left) / width,
                (far - near) / height,
            )
        val grid = floatArrayOf(columns.toFloat(), rows.toFloat())
        if (item.area.style != HideStyle.SOLID) {
            GLES20.glDisable(GLES20.GL_BLEND)
            GLES20.glDisable(GLES20.GL_SCISSOR_TEST)
            GLES20.glBindFramebuffer(GLES20.GL_FRAMEBUFFER, cellTarget)
            GLES20.glViewport(0, 0, columns, rows)
            cells.use()
            cells.setSamplerTexIdUniform("uPicture", texture, 0)
            cells.setSamplerTexIdUniform("uNoise", noise, 1)
            cells.setFloatsUniform("uArea", area)
            cells.setFloatsUniform("uGrid", grid)
            cells.bindAttributesAndUniforms()
            GLES20.glDrawArrays(GLES20.GL_TRIANGLE_STRIP, 0, 4)
            GLES20.glBindFramebuffer(GLES20.GL_FRAMEBUFFER, target)
            GLES20.glViewport(0, 0, width, height)
        }
        val x = left.toInt().coerceIn(0, width)
        val y = near.toInt().coerceIn(0, height)
        GLES20.glEnable(GLES20.GL_SCISSOR_TEST)
        GLES20.glScissor(
            x,
            y,
            (right.toInt() + 1).coerceIn(x, width) - x,
            (far.toInt() + 1).coerceIn(y, height) - y,
        )
        GLES20.glEnable(GLES20.GL_BLEND)
        GLES20.glBlendFuncSeparate(
            GLES20.GL_SRC_ALPHA,
            GLES20.GL_ONE_MINUS_SRC_ALPHA,
            GLES20.GL_ONE,
            GLES20.GL_ONE_MINUS_SRC_ALPHA,
        )
        val color = item.area.color
        cover.use()
        cover.setSamplerTexIdUniform("uCells", cellTexture, 0)
        cover.setSamplerTexIdUniform("uNoise", noise, 1)
        cover.setFloatsUniform("uArea", floatArrayOf(left, near, right - left, far - near))
        cover.setFloatsUniform("uGrid", grid)
        cover.setFloatUniform("uRadius", pad * CORNER)
        cover.setFloatUniform("uStyle", item.area.style.ordinal.toFloat())
        cover.setFloatsUniform(
            "uColor",
            floatArrayOf(color.red / 255f, color.green / 255f, color.blue / 255f),
        )
        cover.bindAttributesAndUniforms()
        GLES20.glDrawArrays(GLES20.GL_TRIANGLE_STRIP, 0, 4)
    }

    fun release() {
        copy.delete()
        cells.delete()
        cover.delete()
        GlUtil.deleteFbo(cellTarget)
        GlUtil.deleteTexture(cellTexture)
        GlUtil.deleteTexture(noise)
    }

    private fun program(fragment: String) =
        GlProgram(VERTEX, fragment).apply {
            setBufferAttribute(
                "aFramePosition",
                GlUtil.getNormalizedCoordinateBounds(),
                GlUtil.HOMOGENEOUS_COORDINATE_VECTOR_SIZE,
            )
        }

    private fun texture(size: Int, pixels: ByteArray?): Int {
        val texture = GlUtil.generateTexture()
        GlUtil.bindTexture(GLES20.GL_TEXTURE_2D, texture, GLES20.GL_NEAREST)
        GLES20.glTexImage2D(
            GLES20.GL_TEXTURE_2D,
            0,
            GLES20.GL_RGBA,
            size,
            size,
            0,
            GLES20.GL_RGBA,
            GLES20.GL_UNSIGNED_BYTE,
            pixels?.let { ByteBuffer.allocateDirect(it.size).put(it).apply { rewind() } },
        )
        GlUtil.checkGlError()
        return texture
    }

    companion object {
        private const val CELL_LIMIT = 16
        private const val CELL = 0.09f
        private const val CELLS_ACROSS = 5f
        private const val PAD = 0.003f

        // Rounding this far keeps the corner outside the area itself, so no corner is uncovered.
        private const val CORNER = 2.6f

        private val NOISE = newNoise()

        fun newNoise(): ByteArray =
            ByteArray(CELL_LIMIT * CELL_LIMIT * 4).also { SecureRandom().nextBytes(it) }

        private const val VERTEX =
            """
attribute vec4 aFramePosition;
varying highp vec2 vAt;
void main() {
  gl_Position = aFramePosition;
  vAt = aFramePosition.xy * 0.5 + 0.5;
}
"""

        private const val COPY =
            """
precision highp float;
uniform sampler2D uPicture;
varying highp vec2 vAt;
void main() {
  gl_FragColor = vec4(texture2D(uPicture, vAt).rgb, 1.0);
}
"""

        private const val CELLS =
            """
precision highp float;
uniform sampler2D uPicture;
uniform sampler2D uNoise;
uniform vec4 uArea;
uniform vec2 uGrid;
void main() {
  vec2 cell = floor(gl_FragCoord.xy);
  vec3 sum = vec3(0.0);
  vec3 all = vec3(0.0);
  for (int y = 0; y < 24; y++) {
    for (int x = 0; x < 24; x++) {
      vec2 part = (vec2(float(x), float(y)) + 0.5) / 24.0;
      vec2 at = (cell + part) / uGrid;
      sum += texture2D(uPicture, clamp(uArea.xy + uArea.zw * at, 0.0, 1.0)).rgb;
      all += texture2D(uPicture, clamp(uArea.xy + uArea.zw * part, 0.0, 1.0)).rgb;
    }
  }
  vec4 noise = texture2D(uNoise, (cell + 0.5) / 16.0) - 0.5;
  vec3 colour = mix(all, sum, 0.6) / 576.0;
  gl_FragColor = vec4(colour + noise.a * 0.18 + noise.rgb * 0.03, 1.0);
}
"""

        private const val COVER =
            """
precision highp float;
uniform sampler2D uCells;
uniform sampler2D uNoise;
uniform vec4 uArea;
uniform vec2 uGrid;
uniform float uRadius;
uniform float uStyle;
uniform vec3 uColor;
vec3 cell(vec2 at) {
  return texture2D(uCells, (clamp(at, vec2(0.0), uGrid - 1.0) + 0.5) / 16.0).rgb;
}
vec4 weights(float t) {
  float u = 1.0 - t;
  return vec4(u * u * u, 3.0 * t * t * t - 6.0 * t * t + 4.0,
      3.0 * u * u * u - 6.0 * u * u + 4.0, t * t * t) / 6.0;
}
vec3 smoothed(vec2 at) {
  vec2 from = floor(at - 0.5);
  vec2 part = at - 0.5 - from;
  vec4 across = weights(part.x);
  vec4 down = weights(part.y);
  vec3 sum = vec3(0.0);
  for (int y = 0; y < 4; y++) {
    vec3 row = cell(from + vec2(-1.0, float(y) - 1.0)) * across.x
        + cell(from + vec2(0.0, float(y) - 1.0)) * across.y
        + cell(from + vec2(1.0, float(y) - 1.0)) * across.z
        + cell(from + vec2(2.0, float(y) - 1.0)) * across.w;
    float share = y == 0 ? down.x : y == 1 ? down.y : y == 2 ? down.z : down.w;
    sum += row * share;
  }
  return sum;
}
void main() {
  vec2 size = uArea.zw;
  vec2 inside = gl_FragCoord.xy - uArea.xy;
  vec2 corner = abs(inside - size * 0.5) - (size * 0.5 - uRadius);
  float edge = length(max(corner, 0.0)) + min(max(corner.x, corner.y), 0.0) - uRadius;
  float alpha = clamp(0.5 - edge, 0.0, 1.0);
  vec2 at = clamp(inside / size, 0.0, 1.0) * uGrid;
  vec3 color = uColor;
  if (uStyle < 0.5) {
    color = smoothed(at);
  } else if (uStyle < 1.5) {
    vec2 tile = min(floor(at * 3.0), uGrid * 3.0 - 1.0);
    float shade = texture2D(uNoise, (mod(tile, 16.0) + 0.5) / 16.0).a - 0.5;
    color = smoothed((tile + 0.5) / 3.0) + shade * 0.11;
  }
  gl_FragColor = vec4(color, alpha);
}
"""
    }
}
