package so.cap.mobile.services.capture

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
internal class ControlPlace(val top: Int, val middle: Int, val marks: List<ControlMark>)

/** A pixel of the control, and how far each channel may be from [colour]. */
internal class ControlMark(val x: Int, val y: Int, val colour: Int, val near: Int)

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
    private val folder: File,
    private val main: Handler,
    private val onStep: (PageStep) -> Unit,
) {
    private val thread = HandlerThread("page-recorder").apply { start() }
    private val work = Handler(thread.looper)
    private val reader =
        ImageReader.newInstance(screen.width, screen.height, PixelFormat.RGBA_8888, IMAGES)
    private val smallStep = area.height().toFloat() / strip.second
    private var display: VirtualDisplay? = null
    private var take: Take? = null

    /**
     * What there was before the screen turned into something else. That can be another app, but
     * also the notifications, or a page pulled past its end, so it is only given up for a longer
     * one.
     */
    private var earlier: Take? = null
    private var held: Image? = null
    private var control: ControlPlace? = null
    private var controlSeen: CompletableDeferred<Boolean>? = null
    private var last: CompletableDeferred<Unit>? = null
    private var covered: IntArray? = null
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
            covered = held?.let(::across)
            last = taken
            // The screen may have nothing more to draw, and it is only good without the control.
            held?.let { look(it) }
        }
        if (withTimeoutOrNull(LAST_MILLIS) { taken.await() } != null) return
        // What was under the control can have its colours in the very same places, as Cap's own
        // screens do. By now it has gone if anything there has changed.
        val checked = CompletableDeferred<Unit>()
        work.post {
            held?.takeIf { last != null && uncovered(it) }?.let { look(it, uncovered = true) }
            checked.complete(Unit)
        }
        checked.await()
    }

    /** The pixels of [image] straight across the middle of the control. */
    private fun across(image: Image): IntArray? {
        val control = control ?: return null
        val plane = image.planes[0]
        val row = IntArray(area.width())
        val pixels = plane.buffer.asIntBuffer()
        pixels.position(control.middle * plane.rowStride / 4 + area.left)
        pixels.get(row)
        return row
    }

    private fun uncovered(image: Image): Boolean {
        val before = covered ?: return false
        val now = across(image) ?: return false
        return now.indices.count { now[it] != before[it] } > now.size / CHANGED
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
            val takes = listOfNotNull(earlier, take)
            val kept = takes.maxByOrNull { it.page.rows }?.takeIf { it.page.rows > 0 }
            takes.forEach { if (it !== kept) it.spool.close() }
            stopped.complete(kept?.run { RecordedPage(spool, page.top, page.end) })
            thread.quitSafely()
        }
        return stopped.await()
    }

    private fun next() {
        if (ended) return
        val image = reader.acquireLatestImage() ?: return
        held?.close()
        held = image
        look(image)
        work.removeCallbacks(settled)
        work.postDelayed(settled, STILL_MILLIS)
    }

    private fun look(image: Image, uncovered: Boolean = false) {
        val plane = image.planes[0]
        val pixels = plane.buffer.asIntBuffer()
        val stride = plane.rowStride / 4
        val visible = control?.let { shows(it, pixels, stride) } ?: false
        val ending = last
        if (ending != null && visible && !uncovered) return
        val now =
            take
                ?: Take(control?.takeIf { visible }?.let { it.top - area.top } ?: area.height())
                    .also { take = it }
        controlSeen?.complete(visible)
        controlSeen = null
        val usable = if (ending != null) area.height() else now.page.usable
        val frame =
            ScrollFrame.of(area.width(), usable) { row, into ->
                pixels.position((row + area.top) * stride + area.left)
                pixels.get(into)
            }
        val before = earlier
        if (before != null) {
            val step = if (ending != null) before.page.finish(frame) else before.page.add(frame)
            if (step.outcome == StitchStep.Outcome.PLACED) {
                now.spool.close()
                take = before
                earlier = null
                keep(before, step, plane)
            } else if (ending == null) keep(now, now.page.add(frame), plane)
        } else keep(now, if (ending != null) now.page.finish(frame) else now.page.add(frame), plane)
        ending?.complete(Unit)
        last = null
    }

    private fun settle() {
        val now = take ?: return
        val image = held ?: return
        if (ended || lostSince == 0L) return
        val step = now.page.settle()
        if (step != null) return keep(now, step, image.planes[0])
        if (now.page.hurried) main.post { onStep(PageStep.Lost(still = true)) }
        if (earlier == null && now.page.rows < area.height() * LONG) {
            earlier = now
            take = null
            look(image)
        }
    }

    private fun keep(take: Take, step: StitchStep, plane: Image.Plane) {
        val pixels = plane.buffer
        val rowBytes = plane.rowStride
        try {
            if (step.restarted) take.spool.clear()
            val corner = area.top * rowBytes + area.left * plane.pixelStride
            step.copies.forEach { take.spool.write(it, pixels, corner, rowBytes) }
        } catch (_: IOException) {
            ended = true
            main.post { onStep(PageStep.Failed) }
            return
        }
        if (step.restarted) take.unseen.clear()
        step.copies.mapTo(take.unseen) { small(it, pixels.asIntBuffer(), rowBytes / 4) }
        report(take, step)
    }

    private fun report(take: Take, step: StitchStep) {
        val page = take.page
        val now = SystemClock.uptimeMillis()
        if (step.outcome != StitchStep.Outcome.LOST) lostSince = 0
        else if (lostSince == 0L) lostSince = now
        var restarted = step.restarted
        if (earlier != null) {
            // A page with something moving on it is never still, so time tells as well.
            if (step.outcome == StitchStep.Outcome.LOST) {
                if (!page.scrolled && now - lostSince > SETTLED_MILLIS) work.post(settled)
                return
            }
            if (page.rows < area.height() * LONG) return
            earlier?.spool?.close()
            earlier = null
            restarted = true
        }
        val said =
            when (step.outcome) {
                StitchStep.Outcome.LOST -> {
                    if (!page.scrolled && now - lostSince > SETTLED_MILLIS) work.post(settled)
                    // A page pulled past its end stretches until it is let go. That starts from
                    // rest, and scrolling too fast doesn't.
                    if (now - lostSince < if (page.hurried) HURRY_MILLIS else PULL_MILLIS) return
                    PageStep.Lost(still = false)
                }
                StitchStep.Outcome.PLAIN -> return
                StitchStep.Outcome.FULL,
                StitchStep.Outcome.PLACED ->
                    PageStep.Placed(
                        take.unseen.toList(),
                        restarted,
                        page.scrolled,
                        page.rows.toFloat() / area.height(),
                    )
            }
        if (said is PageStep.Placed) take.unseen.clear()
        main.post {
            onStep(said)
            if (step.outcome == StitchStep.Outcome.FULL) onStep(PageStep.Full)
        }
    }

    private fun shows(control: ControlPlace, pixels: IntBuffer, stride: Int): Boolean =
        control.marks.all { mark ->
            val pixel = pixels.get(mark.y * stride + mark.x)
            CHANNELS.all { (from, to) ->
                abs((pixel shr from and 0xFF) - (mark.colour shr to and 0xFF)) <= mark.near
            }
        }

    /** The rows of [copy] at the strip's size, each pixel the average of a few. */
    private fun small(copy: PageCopy, pixels: IntBuffer, stride: Int): SmallRows {
        val width = strip.first
        val across = area.width().toFloat() / width
        val top = ceil(copy.pageTop / smallStep).toInt()
        val end = ceil((copy.pageTop + copy.rows) / smallStep).toInt()
        val out = IntArray(maxOf(0, end - top) * width)
        val row = IntArray(area.width())
        val sums = IntArray(width * 3)
        for (y in top until end) {
            sums.fill(0)
            for (part in 0 until PARTS) {
                val pageRow = ((y + part.toFloat() / PARTS) * smallStep).toInt()
                val from =
                    (pageRow - copy.pageTop).coerceIn(0, copy.rows - 1) + copy.frameTop + area.top
                pixels.position(from * stride + area.left)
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

    /** One page: where its rows go, their pixels, and those the person hasn't been shown yet. */
    private inner class Take(usable: Int) {
        val page = ScrollStitcher(usable)
        val spool = PageSpool(File.createTempFile("page", ".rows", folder), area.width())
        val unseen = mutableListOf<SmallRows>()
    }

    private companion object {
        const val IMAGES = 3

        /** A page of this many screens is never given up for another. */
        const val LONG = 1.5f
        const val PARTS = 4
        const val STILL_MILLIS = 250L
        const val SETTLED_MILLIS = 900L
        const val HURRY_MILLIS = 600L
        const val PULL_MILLIS = 1_500L
        const val START_MILLIS = 2_000L
        const val LAST_MILLIS = 700L

        /** One pixel in this many is more than what is left of an animation on the control. */
        const val CHANGED = 40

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
}
