package so.cap.mobile.services.capture

import android.graphics.Bitmap
import android.graphics.PixelFormat
import android.graphics.Rect
import android.hardware.display.DisplayManager
import android.hardware.display.VirtualDisplay
import android.media.Image
import android.media.ImageReader
import android.media.projection.MediaProjection
import android.os.Handler
import android.os.HandlerThread
import android.os.SystemClock
import android.util.Size
import java.io.File
import java.io.IOException
import java.nio.ByteBuffer
import java.nio.IntBuffer
import kotlin.math.abs
import kotlin.math.ceil
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.withTimeoutOrNull
import so.cap.kit.PageCopy
import so.cap.kit.PageSpool
import so.cap.kit.ScrollFrame
import so.cap.kit.ScrollStitcher
import so.cap.kit.StitchStep

/** What the recorder made of the latest screen. */
internal sealed interface PageStep {
    /** The screen has its place on the page, which is now [screens] screens long. */
    data class Placed(
        val added: List<SmallRows>,
        val restarted: Boolean,
        val moved: Boolean,
        val screens: Float,
    ) : PageStep

    /** The screen fits nowhere on the page. It is [still] if that isn't from scrolling fast. */
    data class Lost(val still: Boolean) : PageStep

    data object Full : PageStep

    /** The phone is out of room. */
    data object Failed : PageStep
}

/** Where Cap's own control is on the screen, and how to tell whether it can be seen there. */
internal class ControlPlace(val top: Int, val colour: Int, val points: List<Pair<Int, Int>>)

/**
 * Watches the screen while the person scrolls it and keeps the page it adds up to. [area] is the
 * part of the screen that belongs to apps. Everything happens on its own thread; [onStep] is called
 * on the main one.
 */
internal class PageRecorder(
    private val projection: MediaProjection,
    private val screen: Size,
    private val density: Int,
    private val area: Rect,
    private val strip: Pair<Int, Int>,
    file: File,
    private val main: Handler,
    private val onStep: (PageStep) -> Unit,
) {
    private val thread = HandlerThread("page-recorder").apply { start() }
    private val work = Handler(thread.looper)
    private val spool = PageSpool(file, screen.width)
    private val reader =
        ImageReader.newInstance(screen.width, screen.height, PixelFormat.RGBA_8888, IMAGES)
    private val smallStep = area.height().toFloat() / strip.second
    private var display: VirtualDisplay? = null
    private var stitcher: ScrollStitcher? = null
    private var held: Image? = null
    private var control: ControlPlace? = null
    private var controlSeen: CompletableDeferred<Boolean>? = null
    private var last: CompletableDeferred<Unit>? = null
    private var lostSince = 0L
    private var ended = false

    private val settled = Runnable { settle() }

    /** Starts watching and returns whether [control] shows, which some apps don't allow. */
    suspend fun start(control: ControlPlace?): Boolean {
        val seen = CompletableDeferred<Boolean>()
        this.control = control
        controlSeen = seen
        reader.setOnImageAvailableListener({ next() }, work)
        display =
            projection.createVirtualDisplay(
                "Cap page",
                screen.width,
                screen.height,
                density,
                DisplayManager.VIRTUAL_DISPLAY_FLAG_AUTO_MIRROR,
                reader.surface,
                null,
                work,
            )
        return withTimeoutOrNull(START_MILLIS) { seen.await() } ?: false
    }

    /**
     * Takes one more screen, now that the control has gone, so that what it covered is on the page.
     */
    suspend fun finish() {
        val taken = CompletableDeferred<Unit>()
        work.post {
            last = taken
            // The screen may have nothing more to draw, and it is only good without the control.
            held?.let(::take)
        }
        withTimeoutOrNull(LAST_MILLIS) { taken.await() }
    }

    /** Stops watching. Returns the page, which has to be closed, or null if there is none. */
    suspend fun stop(): RecordedPage? {
        val stopped = CompletableDeferred<RecordedPage?>()
        work.post {
            ended = true
            work.removeCallbacks(settled)
            display?.release()
            held?.close()
            held = null
            reader.close()
            val page = stitcher?.takeIf { it.rows > 0 }?.let { RecordedPage(spool, it.top, it.end) }
            if (page == null) spool.close()
            stopped.complete(page)
            thread.quitSafely()
        }
        return stopped.await()
    }

    private fun next() {
        if (ended) return
        val image = reader.acquireLatestImage() ?: return
        held?.close()
        held = image
        take(image)
        work.removeCallbacks(settled)
        work.postDelayed(settled, STILL_MILLIS)
    }

    private fun take(image: Image) {
        val plane = image.planes[0]
        val pixels = plane.buffer.asIntBuffer()
        val stride = plane.rowStride / 4
        val visible = control?.let { shows(it, pixels, stride) } ?: false
        val ending = last
        if (ending != null && visible) return
        val page =
            stitcher
                ?: ScrollStitcher(
                        control?.takeIf { visible }?.let { it.top - area.top } ?: area.height()
                    )
                    .also { stitcher = it }
        controlSeen?.complete(visible)
        controlSeen = null
        val usable = if (ending != null) area.height() else page.usable
        val frame =
            ScrollFrame.of(screen.width, usable) { row, into ->
                pixels.position((row + area.top) * stride)
                pixels.get(into)
            }
        val step = if (ending != null) page.finish(frame) else page.add(frame)
        if (keep(step, plane.buffer, plane.rowStride)) report(step, page)
        ending?.complete(Unit)
        last = null
    }

    private fun settle() {
        val page = stitcher ?: return
        val image = held ?: return
        if (ended || lostSince == 0L) return
        val step = page.settle()
        if (step == null) {
            if (page.rows < area.height() * 3 / 2) {
                stitcher = null
                take(image)
            } else main.post { onStep(PageStep.Lost(still = true)) }
            return
        }
        val plane = image.planes[0]
        if (keep(step, plane.buffer, plane.rowStride)) report(step, page)
    }

    private fun keep(step: StitchStep, pixels: ByteBuffer, rowBytes: Int): Boolean =
        try {
            if (step.restarted) spool.clear()
            step.copies.forEach { spool.write(it, pixels, area.top * rowBytes, rowBytes) }
            smaller = step.copies.map { small(it, pixels.asIntBuffer(), rowBytes / 4) }
            true
        } catch (_: IOException) {
            ended = true
            main.post { onStep(PageStep.Failed) }
            false
        }

    private var smaller = emptyList<SmallRows>()

    private fun report(step: StitchStep, page: ScrollStitcher) {
        val now = SystemClock.uptimeMillis()
        if (step.outcome != StitchStep.Outcome.LOST) lostSince = 0
        else if (lostSince == 0L) lostSince = now
        val said =
            when (step.outcome) {
                StitchStep.Outcome.LOST -> {
                    // A page with something moving on it is never still, so time tells as well.
                    if (!page.scrolled && now - lostSince > SETTLED_MILLIS) work.post(settled)
                    // A page pulled past its end stretches, which is over sooner than this.
                    if (now - lostSince < STRETCH_MILLIS) return
                    PageStep.Lost(still = false)
                }
                StitchStep.Outcome.PLAIN -> return
                StitchStep.Outcome.FULL,
                StitchStep.Outcome.PLACED ->
                    PageStep.Placed(
                        smaller,
                        step.restarted,
                        page.scrolled,
                        page.rows.toFloat() / area.height(),
                    )
            }
        main.post {
            onStep(said)
            if (step.outcome == StitchStep.Outcome.FULL) onStep(PageStep.Full)
        }
    }

    private fun shows(control: ControlPlace, pixels: IntBuffer, stride: Int): Boolean =
        control.points.all { (x, y) ->
            val pixel = pixels.get(y * stride + x)
            CHANNELS.all { (from, to) ->
                abs((pixel shr from and 0xFF) - (control.colour shr to and 0xFF)) <= 3
            }
        }

    /** The rows of [copy] at the strip's size, each pixel the average of a few. */
    private fun small(copy: PageCopy, pixels: IntBuffer, stride: Int): SmallRows {
        val width = strip.first
        val across = screen.width.toFloat() / width
        val top = ceil(copy.pageTop / smallStep).toInt()
        val end = ceil((copy.pageTop + copy.rows) / smallStep).toInt()
        val out = IntArray(maxOf(0, end - top) * width)
        val row = IntArray(screen.width)
        val sums = IntArray(width * 3)
        for (y in top until end) {
            sums.fill(0)
            for (part in 0 until PARTS) {
                val pageRow = ((y + part.toFloat() / PARTS) * smallStep).toInt()
                val from =
                    (pageRow - copy.pageTop).coerceIn(0, copy.rows - 1) + copy.frameTop + area.top
                pixels.position(from * stride)
                pixels.get(row)
                for (x in 0 until width) {
                    for (sample in 0 until PARTS) {
                        val pixel = row[((x + sample.toFloat() / PARTS) * across).toInt()]
                        sums[x * 3] += pixel and 0xFF
                        sums[x * 3 + 1] += pixel shr 8 and 0xFF
                        sums[x * 3 + 2] += pixel shr 16 and 0xFF
                    }
                }
            }
            for (x in 0 until width) {
                val count = PARTS * PARTS
                out[(y - top) * width + x] =
                    (0xFF shl 24) or
                        (sums[x * 3] / count shl 16) or
                        (sums[x * 3 + 1] / count shl 8) or
                        (sums[x * 3 + 2] / count)
            }
        }
        return SmallRows(top, end - top, out)
    }

    private companion object {
        const val IMAGES = 3
        const val PARTS = 4
        const val STILL_MILLIS = 250L
        const val SETTLED_MILLIS = 900L
        const val STRETCH_MILLIS = 450L
        const val START_MILLIS = 2_000L
        const val LAST_MILLIS = 700L

        /** Where red, green and blue are in a captured pixel, and in a colour. */
        val CHANNELS = listOf(0 to 16, 8 to 8, 16 to 0)
    }
}

/** A page that has been captured, on disk until it is closed. */
internal class RecordedPage(val spool: PageSpool, val top: Int, val end: Int) :
    AutoCloseable by spool {
    val width: Int
        get() = spool.width

    val rows: Int
        get() = end - top

    /** At most the first [rows] rows as a picture. */
    fun beginning(rows: Int): Bitmap {
        val count = minOf(rows, this.rows)
        val rgb = spool.rgb(top, count)
        val pixels =
            IntArray(width * count) {
                (0xFF shl 24) or
                    (rgb[it * 3].toInt() and 0xFF shl 16) or
                    (rgb[it * 3 + 1].toInt() and 0xFF shl 8) or
                    (rgb[it * 3 + 2].toInt() and 0xFF)
            }
        return Bitmap.createBitmap(pixels, width, count, Bitmap.Config.ARGB_8888)
    }
}
