package so.cap.media

import android.graphics.Color
import android.graphics.PixelFormat
import android.media.ImageReader
import android.media.MediaCodec
import android.media.MediaCodecList
import android.media.MediaExtractor
import android.media.MediaFormat
import android.opengl.EGL14
import android.opengl.EGLConfig
import android.opengl.EGLExt
import android.opengl.GLES20
import android.os.Handler
import android.os.HandlerThread
import android.view.Surface
import androidx.test.platform.app.InstrumentationRegistry
import java.io.File
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.util.concurrent.CompletableFuture
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.TimeUnit
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue

internal const val WAIT_SECONDS = 60L

private const val KEPT_FRAMES = 4
private const val REPEATED_FRAMES = 16

internal val PALETTE =
    listOf(
        Color.RED,
        Color.GREEN,
        Color.BLUE,
        Color.YELLOW,
        Color.CYAN,
        Color.MAGENTA,
        Color.WHITE,
        Color.DKGRAY,
    )

internal fun nearest(colour: Int): Int = PALETTE.minBy {
    val red = Color.red(it) - Color.red(colour)
    val green = Color.green(it) - Color.green(colour)
    val blue = Color.blue(it) - Color.blue(colour)
    red * red + green * green + blue * blue
}

internal fun name(colour: Int): String =
    when (colour) {
        Color.RED -> "red"
        Color.GREEN -> "green"
        Color.BLUE -> "blue"
        Color.YELLOW -> "yellow"
        Color.CYAN -> "cyan"
        Color.MAGENTA -> "magenta"
        Color.WHITE -> "white"
        Color.DKGRAY -> "grey"
        else -> "#%08x".format(colour)
    }

internal fun outputDirectory(name: String): File {
    val arguments = InstrumentationRegistry.getArguments()
    val root =
        arguments.getString("additionalTestOutputDir")?.let(::File)
            ?: InstrumentationRegistry.getInstrumentation().targetContext.cacheDir
    return File(root, name).apply {
        deleteRecursively()
        mkdirs()
    }
}

internal fun grant(permission: String) {
    val instrumentation = InstrumentationRegistry.getInstrumentation()
    instrumentation.uiAutomation.grantRuntimePermission(
        instrumentation.targetContext.packageName,
        permission,
    )
}

internal class SensorPainter(surface: Surface) {
    private val display = EGL14.eglGetDisplay(EGL14.EGL_DEFAULT_DISPLAY)
    private val context: android.opengl.EGLContext
    private val target: android.opengl.EGLSurface
    private val width: Int
    private val height: Int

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
        target =
            EGL14.eglCreateWindowSurface(
                display,
                configs[0],
                surface,
                intArrayOf(EGL14.EGL_NONE),
                0,
            )
        check(EGL14.eglMakeCurrent(display, target, target, context))
        val size = IntArray(2)
        EGL14.eglQuerySurface(display, target, EGL14.EGL_WIDTH, size, 0)
        EGL14.eglQuerySurface(display, target, EGL14.EGL_HEIGHT, size, 1)
        width = size[0]
        height = size[1]
    }

    fun grid(columns: Int, rows: Int, colours: List<Int>, timeNs: Long) {
        check(colours.size == columns * rows)
        GLES20.glViewport(0, 0, width, height)
        GLES20.glEnable(GLES20.GL_SCISSOR_TEST)
        for (row in 0 until rows) {
            for (column in 0 until columns) {
                val colour = colours[row * columns + column]
                val left = column * width / columns
                val right = (column + 1) * width / columns
                val bottom = height - (row + 1) * height / rows
                val top = height - row * height / rows
                GLES20.glScissor(left, bottom, right - left, top - bottom)
                GLES20.glClearColor(
                    Color.red(colour) / 255f,
                    Color.green(colour) / 255f,
                    Color.blue(colour) / 255f,
                    1f,
                )
                GLES20.glClear(GLES20.GL_COLOR_BUFFER_BIT)
            }
        }
        EGLExt.eglPresentationTimeANDROID(display, target, timeNs)
        check(EGL14.eglSwapBuffers(display, target))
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
    }
}

internal class Picture(
    val timeNs: Long,
    private val width: Int,
    private val height: Int,
    private val colourAt: (x: Int, y: Int) -> Int,
) {
    fun raw(across: Float, down: Float): Int =
        colourAt(
            (across * width).toInt().coerceIn(0, width - 1),
            (down * height).toInt().coerceIn(0, height - 1),
        )

    fun colour(across: Float, down: Float): Int = nearest(raw(across, down))

    fun grid(columns: Int, rows: Int): List<Int> =
        (0 until rows).flatMap { row ->
            (0 until columns).map { column ->
                colour((column + 0.5f) / columns, (row + 0.5f) / rows)
            }
        }

    fun assertGrid(message: String, columns: Int, rows: Int, colours: List<Int>) {
        assertEquals(message, colours.map(::name), grid(columns, rows).map(::name))
    }
}

internal class FrameReaders {
    private val thread = HandlerThread("frame-readers").apply { start() }
    private val handler = Handler(thread.looper)
    private val readers = ArrayList<FrameReader>()

    fun reader(width: Int, height: Int): FrameReader =
        FrameReader(width, height, handler).also(readers::add)

    fun settle() {
        val settled = CompletableFuture<Unit>()
        handler.post { settled.complete(Unit) }
        settled.get(WAIT_SECONDS, TimeUnit.SECONDS)
    }

    fun close() {
        readers.forEach(FrameReader::close)
        thread.quitSafely()
    }
}

internal class FrameReader(width: Int, height: Int, handler: Handler) {
    private val reader = ImageReader.newInstance(width, height, PixelFormat.RGBA_8888, 4)
    private val frames = LinkedBlockingQueue<Picture>()
    private val lock = Any()
    private var closed = false

    @Volatile
    var received = 0
        private set

    val surface: Surface
        get() = reader.surface

    init {
        reader.setOnImageAvailableListener({ synchronized(lock) { if (!closed) read() } }, handler)
    }

    private fun read() {
        reader.acquireNextImage()?.use { image ->
            val plane = image.planes[0]
            val pixels = ByteBuffer.allocate(plane.buffer.remaining()).put(plane.buffer)
            val rowStride = plane.rowStride
            val pixelStride = plane.pixelStride
            received += 1
            while (frames.size >= KEPT_FRAMES) frames.poll()
            frames.put(
                Picture(image.timestamp, image.width, image.height) { x, y ->
                    val at = y * rowStride + x * pixelStride
                    Color.rgb(
                        pixels[at].toInt() and 0xFF,
                        pixels[at + 1].toInt() and 0xFF,
                        pixels[at + 2].toInt() and 0xFF,
                    )
                }
            )
        }
    }

    fun next(): Picture =
        checkNotNull(frames.poll(WAIT_SECONDS, TimeUnit.SECONDS)) { "no frame arrived" }

    fun receivedWithin(durationNs: Long): Boolean =
        frames.poll(durationNs, TimeUnit.NANOSECONDS) != null

    fun fresh(): Picture {
        frames.clear()
        return next()
    }

    fun at(timeNs: Long): Picture {
        while (true) {
            val picture = next()
            assertTrue("the frame for $timeNs never arrived", picture.timeNs <= timeNs)
            if (picture.timeNs == timeNs) return picture
        }
    }

    // Closing the reader while the listener still holds an image makes that image's own close
    // throw on API 29, which takes the test process down.
    fun close() {
        synchronized(lock) {
            closed = true
            reader.close()
        }
    }
}

// A workaround for the API 29 emulator's software decoder (c2.android.avc.decoder). When it is
// drained it sometimes hands back its last one or two pictures grey, although each picture is read
// inside the output callback before its buffer is released: 3 of 40 runs at a host load of 24
// without this, 0 of 40 with it. The recordings themselves are good: ffmpeg on the host decodes
// the same files with every picture right, so the grey comes from that decoder's drain and not
// from the file. Why the decoder does it is not known. So the start of the file is fed a second
// time, every frame of the file comes out before the drain, and the repeats are left out.
internal fun <T> decodedFrames(file: File, read: (Picture) -> T): List<Pair<Long, T>> {
    val extractor = MediaExtractor()
    extractor.setDataSource(file.path)
    extractor.selectTrack(0)
    val format = extractor.getTrackFormat(0)
    val thread = HandlerThread("picture-decoder").apply { start() }
    // The API 37 emulator's default H.264 decoder (c2.goldfish.h264.decoder) fails on its first
    // input here (queueCSDInputBuffer error 14), so the software decoder is asked for by name.
    val software =
        MediaCodecList(MediaCodecList.REGULAR_CODECS).codecInfos.first {
            !it.isEncoder &&
                it.isSoftwareOnly &&
                it.supportedTypes.contains(MediaFormat.MIMETYPE_VIDEO_AVC)
        }
    val codec = MediaCodec.createByCodecName(software.name)
    val frames = ArrayList<Pair<Long, T>>()
    val finished = CompletableFuture<List<Pair<Long, T>>>()
    var lastUs = 0L
    var repeated: Int? = null
    codec.setCallback(
        object : MediaCodec.Callback() {
            override fun onInputBufferAvailable(codec: MediaCodec, index: Int) {
                if (finished.isDone) return
                try {
                    if (repeated == null && extractor.sampleTime < 0) {
                        repeated = 0
                        extractor.seekTo(0, MediaExtractor.SEEK_TO_CLOSEST_SYNC)
                    }
                    val again = repeated
                    val size =
                        if (again == REPEATED_FRAMES) -1
                        else extractor.readSampleData(codec.getInputBuffer(index)!!, 0)
                    if (size < 0) {
                        val end = MediaCodec.BUFFER_FLAG_END_OF_STREAM
                        codec.queueInputBuffer(index, 0, 0, 0, end)
                        return
                    }
                    if (again == null) lastUs = extractor.sampleTime else repeated = again + 1
                    val time = if (again == null) lastUs else lastUs + again + 1
                    codec.queueInputBuffer(index, 0, size, time, 0)
                    extractor.advance()
                } catch (error: RuntimeException) {
                    finished.completeExceptionally(error)
                }
            }

            override fun onOutputBufferAvailable(
                codec: MediaCodec,
                index: Int,
                info: MediaCodec.BufferInfo,
            ) {
                if (finished.isDone) return
                try {
                    val image = if (info.size > 0) codec.getOutputImage(index) else null
                    if (image != null && info.presentationTimeUs <= lastUs) {
                        val crop = image.cropRect
                        val sample = { plane: Int, column: Int, row: Int ->
                            val source = image.planes[plane]
                            source.buffer[row * source.rowStride + column * source.pixelStride]
                                .toInt() and 0xFF
                        }
                        val picture =
                            Picture(info.presentationTimeUs * 1_000, crop.width(), crop.height()) {
                                x,
                                y ->
                                val left = crop.left + x
                                val top = crop.top + y
                                val luma = 1.164f * (sample(0, left, top) - 16)
                                val blue = sample(1, left / 2, top / 2) - 128
                                val red = sample(2, left / 2, top / 2) - 128
                                Color.rgb(
                                    (luma + 1.596f * red).toInt().coerceIn(0, 255),
                                    (luma - 0.392f * blue - 0.813f * red).toInt().coerceIn(0, 255),
                                    (luma + 2.017f * blue).toInt().coerceIn(0, 255),
                                )
                            }
                        frames += info.presentationTimeUs to read(picture)
                    }
                    codec.releaseOutputBuffer(index, false)
                    if (info.flags and MediaCodec.BUFFER_FLAG_END_OF_STREAM != 0) {
                        finished.complete(frames)
                    }
                } catch (error: RuntimeException) {
                    finished.completeExceptionally(error)
                }
            }

            override fun onError(codec: MediaCodec, e: MediaCodec.CodecException) {
                finished.completeExceptionally(e)
            }

            override fun onOutputFormatChanged(codec: MediaCodec, format: MediaFormat) = Unit
        },
        Handler(thread.looper),
    )
    codec.configure(format, null, null, 0)
    codec.start()
    try {
        return finished.get(5 * WAIT_SECONDS, TimeUnit.SECONDS)
    } finally {
        codec.release()
        extractor.release()
        thread.quitSafely()
    }
}

internal fun decodedSound(file: File): ShortArray {
    val extractor = MediaExtractor()
    extractor.setDataSource(file.path)
    extractor.selectTrack(0)
    val codec = MediaCodec.createDecoderByType(MediaFormat.MIMETYPE_AUDIO_AAC)
    codec.configure(extractor.getTrackFormat(0), null, null, 0)
    codec.start()
    val waitUs = TimeUnit.SECONDS.toMicros(WAIT_SECONDS)
    val info = MediaCodec.BufferInfo()
    val sound = ArrayList<Short>()
    var fed = false
    try {
        while (true) {
            val input = if (fed) -1 else codec.dequeueInputBuffer(0)
            if (input >= 0) {
                val size = extractor.readSampleData(codec.getInputBuffer(input)!!, 0)
                fed = size < 0
                val flags = if (fed) MediaCodec.BUFFER_FLAG_END_OF_STREAM else 0
                codec.queueInputBuffer(
                    input,
                    0,
                    maxOf(0, size),
                    maxOf(0, extractor.sampleTime),
                    flags,
                )
                extractor.advance()
            }
            val output = codec.dequeueOutputBuffer(info, if (fed) waitUs else 0)
            if (output < 0) continue
            val samples = codec.getOutputBuffer(output)!!.order(ByteOrder.nativeOrder())
            val pcm = samples.asShortBuffer()
            while (pcm.hasRemaining()) sound += pcm.get()
            codec.releaseOutputBuffer(output, false)
            if (info.flags and MediaCodec.BUFFER_FLAG_END_OF_STREAM != 0)
                return sound.toShortArray()
        }
    } finally {
        codec.release()
        extractor.release()
    }
}

internal class RecordedTrack(private val directory: File, val segments: List<Segment>) {
    val media: List<Segment>
        get() = segments.filter { !it.isInitialization }

    val length: Double
        get() = media.sumOf { it.duration }

    fun fragment(segment: Segment) = Fragment(File(directory, segment.fileName).readBytes())

    fun joined(name: String): File {
        val file = File(directory, name)
        file.outputStream().use { output ->
            for (segment in segments.sortedBy { it.index }) {
                output.write(File(directory, segment.fileName).readBytes())
            }
        }
        return file
    }

    fun assertWellFormed(timescale: Double) {
        assertEquals(1, segments.count { it.isInitialization })
        assertEquals((1..media.size).toList(), media.map { it.index })
        var time = 0L
        for (segment in media) {
            val fragment = fragment(segment)
            assertEquals(segment.index, fragment.sequence)
            assertEquals(time, fragment.baseTime)
            assertTrue(fragment.samples.first().sync)
            assertTrue(fragment.samples.all { it.duration > 0 })
            assertEquals(segment.duration, fragment.samples.sumOf { it.duration } / timescale, 1e-9)
            assertTrue(segment.duration <= 10)
            assertEquals(segment.bytes, File(directory, segment.fileName).length())
            time += fragment.samples.sumOf { it.duration }
        }
    }
}
