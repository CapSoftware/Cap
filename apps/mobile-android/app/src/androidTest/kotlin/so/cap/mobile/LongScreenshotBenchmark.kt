package so.cap.mobile

import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import android.os.Debug
import androidx.core.graphics.createBitmap
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import java.io.File
import java.nio.ByteBuffer
import java.nio.ByteOrder
import kotlin.concurrent.thread
import kotlin.math.max
import kotlinx.coroutines.runBlocking
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assume.assumeTrue
import org.junit.Test
import org.junit.runner.RunWith
import so.cap.kit.PageSpool
import so.cap.kit.ScrollFrame
import so.cap.kit.ScrollStitcher

/** What a page of 30,000 rows costs. Run it with `-e capBenchmark true`; results go to a file. */
@RunWith(AndroidJUnit4::class)
class LongScreenshotBenchmark {
    private val app = ApplicationProvider.getApplicationContext<CapApplication>()
    private val body = Paint().apply { textSize = 42f }
    private val screen = createBitmap(WIDTH, HEIGHT)

    @Test
    fun aPageOfThirtyThousandRows() {
        assumeTrue(InstrumentationRegistry.getArguments().getString("capBenchmark") == "true")
        val pixels = ByteBuffer.allocateDirect(WIDTH * HEIGHT * 4).order(ByteOrder.nativeOrder())
        val spool = PageSpool(File(app.cacheDir, "benchmark.rows"), WIDTH)
        val stitcher = ScrollStitcher(HEIGHT)
        val times = mutableListOf<Double>()
        var peak = 0L
        var watching = true
        val before = Debug.getPss()
        val watcher = thread { while (watching) peak = max(peak, Debug.getPss()) }
        var at = 0
        while (true) {
            show(at, pixels)
            val started = System.nanoTime()
            val rows = pixels.asIntBuffer()
            val frame =
                ScrollFrame.of(WIDTH, HEIGHT) { row, into ->
                    rows.position(row * WIDTH)
                    rows.get(into)
                }
            val step = if (at == PAGE - HEIGHT) stitcher.finish(frame) else stitcher.add(frame)
            step.copies.forEach { spool.write(it, pixels, 0, WIDTH * 4) }
            times += (System.nanoTime() - started) / 1e6
            if (at == PAGE - HEIGHT) break
            at = minOf(PAGE - HEIGHT, at + STEP)
        }
        val picture = File(app.cacheDir, "benchmark.png")
        val saving = System.nanoTime()
        runBlocking {
            picture.outputStream().use { spool.save(stitcher.top, stitcher.end, it) }
        }
        val saved = (System.nanoTime() - saving) / 1e6
        watching = false
        watcher.join()
        spool.close()
        times.sort()
        File(checkNotNull(app.getExternalFilesDir(null)), "long-screenshot.json")
            .writeText(
                JSONObject()
                    .put("frames", times.size)
                    .put("rows", stitcher.rows)
                    .put("frameMedianMs", times[times.size / 2])
                    .put("frameP95Ms", times[times.size * 95 / 100])
                    .put("saveMs", saved)
                    .put("pictureBytes", picture.length())
                    .put("pssBeforeKb", before)
                    .put("pssPeakKb", peak)
                    .toString()
            )
        picture.delete()
        assertEquals(PAGE, stitcher.rows)
    }

    private fun show(top: Int, into: ByteBuffer) {
        val canvas = Canvas(screen)
        canvas.drawColor(Color.WHITE)
        for (line in top / LINE until (top + HEIGHT) / LINE + 2) {
            val y = (line * LINE - top).toFloat()
            if (line % 9 == 0) {
                body.color = Color.HSVToColor(floatArrayOf(line * 37f % 360, 0.5f, 0.9f))
                canvas.drawRect(48f, y - 40, WIDTH - 48f, y + 10, body)
            } else {
                body.color = Color.BLACK
                canvas.drawText(
                    "Line $line says ${line * 7919 % 10007} and ${line * 31}",
                    48f,
                    y,
                    body,
                )
            }
        }
        into.rewind()
        screen.copyPixelsToBuffer(into)
        into.rewind()
    }

    private companion object {
        const val WIDTH = 1080
        const val HEIGHT = 2280
        const val PAGE = 30_000
        const val STEP = 120
        const val LINE = 60
    }
}
