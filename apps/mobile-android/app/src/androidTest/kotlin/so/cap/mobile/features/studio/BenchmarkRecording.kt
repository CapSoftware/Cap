package so.cap.mobile.features.studio

import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.LinearGradient
import android.graphics.Paint
import android.graphics.Shader
import android.graphics.Typeface
import android.media.MediaCodec
import android.media.MediaCodecInfo
import android.media.MediaCodecList
import android.media.MediaFormat
import android.media.MediaMuxer
import android.opengl.EGL14
import android.opengl.EGLConfig
import android.opengl.EGLExt
import android.opengl.GLES20
import android.opengl.GLUtils
import android.view.Surface
import androidx.core.graphics.createBitmap
import java.io.File
import java.nio.ByteBuffer
import java.nio.ByteOrder
import kotlin.math.PI
import kotlin.math.sin
import kotlin.random.Random

/**
 * A minute of phone screen with the things real recordings have: a page of small text that scrolls
 * and rests, a second page that slides in, typing, and speech with long pauses. Written with the
 * recorder's own encoder settings so an export can treat it like a recording.
 */
class BenchmarkRecording(
    private val width: Int,
    private val height: Int,
    private val seconds: Int,
    private val fps: Int = 30,
) {
    private class Move(val from: Float, val to: Float, val target: Float)

    private val scrolls =
        listOf(
            Move(3f, 5.5f, 0.18f),
            Move(14f, 16f, 0.42f),
            Move(17f, 18.5f, 0.66f),
            Move(33f, 36f, 0.3f),
            Move(46f, 47.5f, 0.8f),
            Move(52f, 57f, 0.1f),
        )

    fun writeScreen(out: File) {
        val video =
            videoTrack(width, height, minOf(8_000_000, width * height * 2)) { surface ->
                Painter(surface, width, height).use { painter ->
                    val first = painter.texture(page(1, Color.WHITE, Color.rgb(12, 14, 20)))
                    val second = painter.texture(page(2, Color.rgb(16, 20, 30), Color.WHITE))
                    val keys = painter.texture(typed())
                    val visible = 1f / PAGES
                    for (index in 0 until seconds * fps) {
                        val time = index.toFloat() / fps
                        val offset = scroll(time) * (1 - visible)
                        val slide = ease((time - 26f) / 0.5f) - ease((time - 42f) / 0.5f)
                        painter.draw(first, -slide * 2, 0f, 2f, 2f, 0f, offset, 1f, visible)
                        if (slide > 0f) {
                            painter.draw(
                                second,
                                (1 - slide) * 2,
                                0f,
                                2f,
                                2f,
                                0f,
                                offset,
                                1f,
                                visible,
                            )
                        }
                        if (time in 8f..13f) {
                            val letters = ((time - 8f) * 9).toInt() / 45f
                            painter.draw(keys, 0f, -1.2f, 2f * letters, 0.12f, 0f, 0f, letters, 1f)
                        }
                        painter.present(index * 1_000_000_000L / fps)
                    }
                }
            }
        write(out, listOf(video, audioTrack()))
    }

    fun writeCamera(out: File, edge: Int = 720) {
        val video =
            videoTrack(edge, edge, 4_000_000) { surface ->
                Painter(surface, edge, edge).use { painter ->
                    val face = painter.texture(portrait(edge))
                    for (index in 0 until seconds * fps) {
                        val time = index.toFloat() / fps
                        val x = 0.05f + 0.05f * sin(time * 1.7f)
                        val y = 0.05f + 0.05f * sin(time * 2.3f)
                        painter.draw(face, 0f, 0f, 2f, 2f, x, y, 0.9f, 0.9f)
                        painter.present(index * 1_000_000_000L / fps)
                    }
                }
            }
        write(out, listOf(video))
    }

    private fun scroll(time: Float): Float {
        var at = 0f
        for (move in scrolls) {
            at += (move.target - at) * ease((time - move.from) / (move.to - move.from))
        }
        return at
    }

    private fun ease(value: Float): Float = value.coerceIn(0f, 1f).let { it * it * (3 - 2 * it) }

    private fun page(seed: Int, paper: Int, ink: Int): Bitmap {
        val random = Random(seed)
        val bitmap = createBitmap(width, height * PAGES)
        val canvas = Canvas(bitmap)
        canvas.drawColor(paper)
        val paint = Paint(Paint.ANTI_ALIAS_FLAG)
        val margin = width * 0.06f
        var y = height * 0.06f
        while (y < bitmap.height - height * 0.1f) {
            paint.shader = null
            paint.color = ink
            paint.typeface = Typeface.DEFAULT_BOLD
            paint.textSize = width * 0.055f
            canvas.drawText(words(random, 3), margin, y, paint)
            y += width * 0.07f
            paint.typeface = Typeface.DEFAULT
            paint.textSize = width * 0.032f
            repeat(6) {
                canvas.drawText(words(random, 8), margin, y, paint)
                y += width * 0.048f
            }
            val card = width * 0.4f
            paint.shader =
                LinearGradient(
                    margin,
                    y,
                    width - margin,
                    y + card,
                    Color.rgb(random.nextInt(256), random.nextInt(256), random.nextInt(256)),
                    Color.rgb(random.nextInt(256), random.nextInt(256), random.nextInt(256)),
                    Shader.TileMode.CLAMP,
                )
            canvas.drawRoundRect(margin, y, width - margin, y + card, 40f, 40f, paint)
            y += card + width * 0.12f
        }
        return bitmap
    }

    private fun typed(): Bitmap {
        val bitmap = createBitmap(width, (height * 0.06f).toInt())
        val canvas = Canvas(bitmap)
        canvas.drawColor(Color.rgb(230, 238, 255))
        val paint = Paint(Paint.ANTI_ALIAS_FLAG)
        paint.color = Color.rgb(20, 40, 90)
        paint.textSize = width * 0.036f
        canvas.drawText(words(Random(9), 9), width * 0.04f, bitmap.height * 0.6f, paint)
        return bitmap
    }

    private fun portrait(edge: Int): Bitmap {
        val random = Random(4)
        val bitmap = createBitmap(edge, edge)
        val canvas = Canvas(bitmap)
        val paint = Paint(Paint.ANTI_ALIAS_FLAG)
        paint.shader =
            LinearGradient(
                0f,
                0f,
                edge.toFloat(),
                edge.toFloat(),
                Color.rgb(70, 92, 120),
                Color.rgb(196, 170, 140),
                Shader.TileMode.CLAMP,
            )
        canvas.drawPaint(paint)
        paint.shader = null
        repeat(4_000) {
            paint.color = Color.argb(28, random.nextInt(256), random.nextInt(256), 128)
            canvas.drawCircle(
                random.nextFloat() * edge,
                random.nextFloat() * edge,
                random.nextFloat() * edge * 0.03f,
                paint,
            )
        }
        paint.color = Color.rgb(224, 178, 150)
        canvas.drawOval(edge * 0.3f, edge * 0.2f, edge * 0.7f, edge * 0.78f, paint)
        paint.color = Color.rgb(40, 30, 30)
        canvas.drawCircle(edge * 0.42f, edge * 0.45f, edge * 0.025f, paint)
        canvas.drawCircle(edge * 0.58f, edge * 0.45f, edge * 0.025f, paint)
        return bitmap
    }

    private fun words(random: Random, count: Int): String =
        (1..count).joinToString(" ") { VOCABULARY[random.nextInt(VOCABULARY.size)] }

    private class Track(
        val format: MediaFormat,
        val samples: List<Pair<ByteArray, MediaCodec.BufferInfo>>,
    )

    private fun write(out: File, tracks: List<Track>) {
        val muxer = MediaMuxer(out.path, MediaMuxer.OutputFormat.MUXER_OUTPUT_MPEG_4)
        val ids = tracks.map { muxer.addTrack(it.format) }
        muxer.start()
        tracks
            .flatMapIndexed { index, track -> track.samples.map { ids[index] to it } }
            .sortedBy { it.second.second.presentationTimeUs }
            .forEach { (id, sample) ->
                muxer.writeSampleData(id, ByteBuffer.wrap(sample.first), sample.second)
            }
        muxer.stop()
        muxer.release()
    }

    private fun videoTrack(
        width: Int,
        height: Int,
        bitrate: Int,
        paint: (Surface) -> Unit,
    ): Track {
        val codec = MediaCodec.createEncoderByType(MediaFormat.MIMETYPE_VIDEO_AVC)
        val format =
            MediaFormat.createVideoFormat(MediaFormat.MIMETYPE_VIDEO_AVC, width, height).apply {
                setInteger(
                    MediaFormat.KEY_COLOR_FORMAT,
                    MediaCodecInfo.CodecCapabilities.COLOR_FormatSurface,
                )
                setInteger(MediaFormat.KEY_BIT_RATE, bitrate)
                setInteger(MediaFormat.KEY_FRAME_RATE, fps)
                setFloat(MediaFormat.KEY_I_FRAME_INTERVAL, 2f)
                setInteger(MediaFormat.KEY_MAX_B_FRAMES, 0)
                setInteger(
                    MediaFormat.KEY_PROFILE,
                    MediaCodecInfo.CodecProfileLevel.AVCProfileHigh,
                )
                setInteger(MediaFormat.KEY_LEVEL, MediaCodecInfo.CodecProfileLevel.AVCLevel5)
            }
        try {
            codec.configure(format, null, null, MediaCodec.CONFIGURE_FLAG_ENCODE)
        } catch (_: MediaCodec.CodecException) {
            codec.reset()
            format.removeKey(MediaFormat.KEY_PROFILE)
            format.removeKey(MediaFormat.KEY_LEVEL)
            codec.configure(format, null, null, MediaCodec.CONFIGURE_FLAG_ENCODE)
        }
        val surface = codec.createInputSurface()
        codec.start()
        val painter = Thread {
            paint(surface)
            codec.signalEndOfInputStream()
        }
        painter.start()
        val track = drain(codec)
        painter.join()
        surface.release()
        return track
    }

    private fun audioTrack(): Track {
        val name =
            MediaCodecList(MediaCodecList.REGULAR_CODECS)
                .findEncoderForFormat(
                    MediaFormat.createAudioFormat(MediaFormat.MIMETYPE_AUDIO_AAC, RATE, 1)
                )
        val codec = MediaCodec.createByCodecName(name)
        codec.configure(
            MediaFormat.createAudioFormat(MediaFormat.MIMETYPE_AUDIO_AAC, RATE, 1).apply {
                setInteger(MediaFormat.KEY_BIT_RATE, 96_000)
            },
            null,
            null,
            MediaCodec.CONFIGURE_FLAG_ENCODE,
        )
        codec.start()
        val total = seconds * RATE + 2 * AAC_FRAMES
        val feeder = Thread {
            var frame = 0
            while (true) {
                val index = codec.dequeueInputBuffer(100_000)
                if (index < 0) continue
                val buffer = checkNotNull(codec.getInputBuffer(index))
                val count = minOf(buffer.remaining() / 2, total - frame)
                for (at in frame until frame + count) buffer.putShort(sound(at))
                codec.queueInputBuffer(
                    index,
                    0,
                    count * 2,
                    frame * 1_000_000L / RATE,
                    if (count == 0) MediaCodec.BUFFER_FLAG_END_OF_STREAM else 0,
                )
                frame += count
                if (count == 0) return@Thread
            }
        }
        feeder.start()
        val encoded = drain(codec)
        feeder.join()
        val kept = encoded.samples.drop(2).take((seconds * RATE + AAC_FRAMES - 1) / AAC_FRAMES)
        kept.forEachIndexed { index, (_, info) ->
            info.presentationTimeUs = index * AAC_FRAMES * 1_000_000L / RATE
        }
        return Track(encoded.format, kept)
    }

    private fun sound(frame: Int): Short {
        val time = frame.toDouble() / RATE
        if (PAUSES.any { time in it }) return 0
        val syllable = 0.5 + 0.5 * sin(2 * PI * 3.1 * time)
        val pitch = 160 + 30 * sin(2 * PI * 0.4 * time)
        val voice = sin(2 * PI * pitch * time) + 0.5 * sin(4 * PI * pitch * time)
        return (voice * syllable * 7_000).toInt().toShort()
    }

    private fun drain(codec: MediaCodec): Track {
        val info = MediaCodec.BufferInfo()
        val samples = mutableListOf<Pair<ByteArray, MediaCodec.BufferInfo>>()
        while (true) {
            val index = codec.dequeueOutputBuffer(info, 100_000)
            if (index < 0) continue
            if (info.size > 0 && info.flags and MediaCodec.BUFFER_FLAG_CODEC_CONFIG == 0) {
                val buffer = checkNotNull(codec.getOutputBuffer(index))
                buffer.position(info.offset).limit(info.offset + info.size)
                val data = ByteArray(info.size).also(buffer::get)
                val kept =
                    MediaCodec.BufferInfo().apply {
                        set(0, info.size, info.presentationTimeUs, info.flags and 1)
                    }
                samples += data to kept
            }
            codec.releaseOutputBuffer(index, false)
            if (info.flags and MediaCodec.BUFFER_FLAG_END_OF_STREAM != 0) break
        }
        val format = codec.outputFormat
        codec.stop()
        codec.release()
        return Track(format, samples)
    }

    private class Painter(surface: Surface, private val width: Int, private val height: Int) :
        AutoCloseable {
        private val display = EGL14.eglGetDisplay(EGL14.EGL_DEFAULT_DISPLAY)
        private val context: android.opengl.EGLContext
        private val window: android.opengl.EGLSurface
        private val program: Int

        init {
            EGL14.eglInitialize(display, IntArray(1), 0, IntArray(1), 0)
            val configs = arrayOfNulls<EGLConfig>(1)
            EGL14.eglChooseConfig(
                display,
                intArrayOf(
                    EGL14.EGL_RED_SIZE,
                    8,
                    EGL14.EGL_GREEN_SIZE,
                    8,
                    EGL14.EGL_BLUE_SIZE,
                    8,
                    EGL14.EGL_RENDERABLE_TYPE,
                    EGL14.EGL_OPENGL_ES2_BIT,
                    EGLExt.EGL_RECORDABLE_ANDROID,
                    1,
                    EGL14.EGL_NONE,
                ),
                0,
                configs,
                0,
                1,
                IntArray(1),
                0,
            )
            context =
                EGL14.eglCreateContext(
                    display,
                    configs[0],
                    EGL14.EGL_NO_CONTEXT,
                    intArrayOf(EGL14.EGL_CONTEXT_CLIENT_VERSION, 2, EGL14.EGL_NONE),
                    0,
                )
            window =
                EGL14.eglCreateWindowSurface(
                    display,
                    configs[0],
                    surface,
                    intArrayOf(EGL14.EGL_NONE),
                    0,
                )
            check(EGL14.eglMakeCurrent(display, window, window, context))
            program = GLES20.glCreateProgram()
            for ((type, code) in
                listOf(GLES20.GL_VERTEX_SHADER to VERTEX, GLES20.GL_FRAGMENT_SHADER to FRAGMENT)) {
                val shader = GLES20.glCreateShader(type)
                GLES20.glShaderSource(shader, code)
                GLES20.glCompileShader(shader)
                GLES20.glAttachShader(program, shader)
            }
            GLES20.glLinkProgram(program)
            GLES20.glUseProgram(program)
            val corner = GLES20.glGetAttribLocation(program, "corner")
            GLES20.glEnableVertexAttribArray(corner)
            GLES20.glVertexAttribPointer(corner, 2, GLES20.GL_FLOAT, false, 0, QUAD)
            GLES20.glViewport(0, 0, width, height)
        }

        fun texture(bitmap: Bitmap): Int {
            val ids = IntArray(1)
            GLES20.glGenTextures(1, ids, 0)
            GLES20.glBindTexture(GLES20.GL_TEXTURE_2D, ids[0])
            for ((name, value) in
                listOf(
                    GLES20.GL_TEXTURE_MIN_FILTER to GLES20.GL_LINEAR,
                    GLES20.GL_TEXTURE_MAG_FILTER to GLES20.GL_LINEAR,
                    GLES20.GL_TEXTURE_WRAP_S to GLES20.GL_CLAMP_TO_EDGE,
                    GLES20.GL_TEXTURE_WRAP_T to GLES20.GL_CLAMP_TO_EDGE,
                )) GLES20.glTexParameteri(GLES20.GL_TEXTURE_2D, name, value)
            GLUtils.texImage2D(GLES20.GL_TEXTURE_2D, 0, bitmap, 0)
            bitmap.recycle()
            return ids[0]
        }

        fun draw(
            texture: Int,
            x: Float,
            y: Float,
            wide: Float,
            tall: Float,
            u: Float,
            v: Float,
            across: Float,
            down: Float,
        ) {
            GLES20.glBindTexture(GLES20.GL_TEXTURE_2D, texture)
            GLES20.glUniform4f(
                GLES20.glGetUniformLocation(program, "place"),
                x - 1,
                1 + y,
                wide,
                -tall,
            )
            GLES20.glUniform4f(GLES20.glGetUniformLocation(program, "part"), u, v, across, down)
            GLES20.glDrawArrays(GLES20.GL_TRIANGLE_STRIP, 0, 4)
        }

        fun present(timeNs: Long) {
            EGLExt.eglPresentationTimeANDROID(display, window, timeNs)
            check(EGL14.eglSwapBuffers(display, window))
        }

        override fun close() {
            EGL14.eglMakeCurrent(
                display,
                EGL14.EGL_NO_SURFACE,
                EGL14.EGL_NO_SURFACE,
                EGL14.EGL_NO_CONTEXT,
            )
            EGL14.eglDestroySurface(display, window)
            EGL14.eglDestroyContext(display, context)
        }
    }

    companion object {
        private const val PAGES = 3
        private const val RATE = 48_000
        private const val AAC_FRAMES = 1024
        val PAUSES = listOf(9.0..13.0, 22.0..26.5, 38.0..43.0)

        private val VOCABULARY =
            ("the quick update moved your recording into a shared folder where people can watch " +
                    "comment and reply before the meeting starts on Tuesday morning Settings " +
                    "Library 1,204 views 98% Illinois will open billing limits")
                .split(" ")

        private val QUAD =
            ByteBuffer.allocateDirect(32)
                .order(ByteOrder.nativeOrder())
                .asFloatBuffer()
                .put(floatArrayOf(0f, 0f, 1f, 0f, 0f, 1f, 1f, 1f))
                .apply { position(0) }

        private const val VERTEX =
            """
            attribute vec2 corner;
            uniform vec4 place;
            uniform vec4 part;
            varying vec2 at;
            void main() {
                gl_Position = vec4(place.xy + corner * place.zw, 0.0, 1.0);
                at = part.xy + corner * part.zw;
            }
            """

        private const val FRAGMENT =
            """
            precision highp float;
            uniform sampler2D image;
            varying vec2 at;
            void main() {
                gl_FragColor = texture2D(image, at);
            }
            """
    }
}
