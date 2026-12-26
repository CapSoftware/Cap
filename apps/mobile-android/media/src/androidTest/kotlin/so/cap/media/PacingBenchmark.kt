package so.cap.media

import android.graphics.Color
import android.os.Debug
import android.os.SystemClock
import android.system.Os
import android.system.OsConstants
import android.util.Log
import android.view.Choreographer
import android.view.Surface
import androidx.test.platform.app.InstrumentationRegistry
import java.io.File
import java.util.Collections
import java.util.concurrent.CompletableFuture
import java.util.concurrent.TimeUnit
import org.junit.Assume.assumeTrue
import org.junit.Before
import org.junit.Test

// Paints something new on every display refresh and reports what reached the file.
class PacingBenchmark {
    private val arguments = InstrumentationRegistry.getArguments()

    private fun number(name: String, otherwise: Int) =
        arguments.getString(name)?.toInt() ?: otherwise

    @Before fun onlyWhenAsked() = assumeTrue(arguments.getString("capBenchmark") == "true")

    @Test
    fun animation() {
        val width = number("width", 720)
        val height = number("height", 1280)
        val fps = number("fps", 60)
        val seconds = number("seconds", 10)
        val directory = outputDirectory("pacing")
        val segments = Collections.synchronizedList(ArrayList<Segment>())
        val renderer = GlFrameRenderer()
        val writer = pacedWriter(directory, VideoFormat(width, height, fps, 8_000_000), segments)
        val source = CompletableFuture<Surface>()
        renderer.attachScreen(width, height, fps, source::complete)
        startPaced(renderer, writer, width, height)
        val surface = source.get(20, TimeUnit.SECONDS)
        val painted = CompletableFuture<Pair<Int, Long>>()
        val animation = Thread {
            android.os.Looper.prepare()
            val painter = SensorPainter(surface)
            val frames = Choreographer.getInstance()
            var count = 0
            var slowest = 0L
            var last = 0L
            val end = System.nanoTime() + seconds * 1_000_000_000L
            val tick =
                object : Choreographer.FrameCallback {
                    override fun doFrame(timeNs: Long) {
                        if (timeNs >= end) {
                            painter.release()
                            painted.complete(count to slowest)
                            android.os.Looper.myLooper()?.quit()
                            return
                        }
                        if (last != 0L) slowest = maxOf(slowest, timeNs - last)
                        last = timeNs
                        painter.grid(
                            4,
                            4,
                            List(16) {
                                if ((it + count) % 16 == 0) Color.WHITE else Color.DKGRAY
                            },
                            timeNs,
                        )
                        count++
                        frames.postFrameCallback(this)
                    }
                }
            frames.postFrameCallback(tick)
            android.os.Looper.loop()
        }
        val before = threads()
        val bytes = Debug.getRuntimeStat("art.gc.bytes-allocated").toLong()
        animation.start()
        val (count, slowest) = painted.get(seconds + 60L, TimeUnit.SECONDS)
        val cpu =
            threads()
                .mapValues { (name, ticks) -> (ticks - (before[name] ?: 0)) / seconds }
                .filterValues { it > 0 }
        val allocated = Debug.getRuntimeStat("art.gc.bytes-allocated").toLong() - bytes
        val stopping = SystemClock.elapsedRealtime()
        val finished = CompletableFuture<Result<Double>>()
        renderer.stopEncoding { writer.finish(null, finished::complete) }
        finished.get(60, TimeUnit.SECONDS).getOrThrow()
        val saved = SystemClock.elapsedRealtime() - stopping
        renderer.release()
        val video = RecordedTrack(directory, segments.filter { it.track == SegmentTrack.VIDEO })
        val times = sampleTimes(video.joined("video.mp4"))
        val gaps = times.zipWithNext { a, b -> (b - a) / 1_000.0 }.sorted()
        Log.i(
            "PacingBenchmark",
            "painted=$count slowestPaint=${slowest / 1_000_000}ms encoded=${times.size} " +
                "gap median=${gaps[gaps.size / 2]} p95=${gaps[gaps.size * 95 / 100]} " +
                "p99=${gaps[gaps.size * 99 / 100]} max=${gaps.last()} " +
                "late=${gaps.count { it > 1_500.0 / fps }} saved=${saved}ms " +
                "allocated=${allocated / 1024 / seconds}KB/s cpu(ms/s)=$cpu",
        )
    }

    // A plain picture, then one full of detail that stays. Reports how soon it is sharp and what
    // keeping it costs.
    @Test
    fun still() {
        val width = number("width", 720)
        val height = number("height", 1280)
        val fps = number("fps", 30)
        val seconds = number("seconds", 10)
        val directory = outputDirectory("still")
        val segments = Collections.synchronizedList(ArrayList<Segment>())
        val renderer = GlFrameRenderer()
        val writer =
            pacedWriter(
                directory,
                VideoFormat(width, height, fps, VideoFormat.screenBitrate(width, height, fps)),
                segments,
            )
        val source = CompletableFuture<Surface>()
        renderer.attachScreen(width, height, fps, source::complete)
        startPaced(renderer, writer, width, height)
        val painter = SensorPainter(source.get(20, TimeUnit.SECONDS))
        painter.grid(1, 1, listOf(Color.DKGRAY), System.nanoTime())
        SystemClock.sleep(1_000)
        val random = java.util.Random(1)
        val columns = width / 8
        val rows = height / 8
        val detail = List(columns * rows) { if (random.nextBoolean()) Color.WHITE else Color.BLACK }
        painter.grid(columns, rows, detail, System.nanoTime())
        val changed = CaptureClock.nowUs()
        SystemClock.sleep(1_000)
        val before = threads()
        SystemClock.sleep(seconds * 1_000L)
        val cpu =
            threads()
                .mapValues { (name, ticks) -> (ticks - (before[name] ?: 0)).toDouble() / seconds }
                .filterValues { it >= 0.5 }
        val finished = CompletableFuture<Result<Double>>()
        renderer.stopEncoding { writer.finish(null, finished::complete) }
        finished.get(60, TimeUnit.SECONDS).getOrThrow()
        painter.release()
        renderer.release()
        val video = RecordedTrack(directory, segments.filter { it.track == SegmentTrack.VIDEO })
        val file = video.joined("video.mp4")
        val errors =
            decodedFrames(file) { picture ->
                var error = 0L
                var count = 0
                for (row in 0 until rows) for (column in 0 until columns) for (edge in
                    1..7 step 2) {
                    val x = column * 8 + edge
                    val y = row * 8 + edge
                    val shown = Color.green(picture.raw((x + 0.5f) / width, (y + 0.5f) / height))
                    val off = shown - Color.green(detail[row * columns + column])
                    error += off * off
                    count++
                }
                error.toDouble() / count
            }
        val first = errors.indexOfFirst { it.second < errors.first().second / 2 }
        val from = errors[first].first
        Log.i(
            "PacingBenchmark",
            "still encoded=${errors.size} bytes=${file.length()} changed=$changed cpu(ms/s)=$cpu " +
                "psnr=" +
                errors.drop(first).take(40).joinToString {
                    "+${(it.first - from) / 1_000}:" +
                        "%.1f".format(10 * kotlin.math.log10(65_025 / it.second))
                },
        )
    }

    private fun sampleTimes(file: File): List<Long> {
        val extractor = android.media.MediaExtractor()
        try {
            extractor.setDataSource(file.path)
            extractor.selectTrack(0)
            return buildList {
                while (extractor.sampleTime >= 0) {
                    add(extractor.sampleTime)
                    extractor.advance()
                }
            }
                .sorted()
        } finally {
            extractor.release()
        }
    }

    private fun threads(): Map<String, Long> {
        val tick = 1_000 / Os.sysconf(OsConstants._SC_CLK_TCK)
        return File("/proc/self/task")
            .listFiles()
            .orEmpty()
            .mapNotNull { task ->
                val stat =
                    try {
                        File(task, "stat").readText()
                    } catch (_: java.io.IOException) {
                        return@mapNotNull null
                    }
                val fields = stat.substringAfterLast(") ").split(' ')
                stat.substringAfter('(').substringBeforeLast(')') to
                    (fields[11].toLong() + fields[12].toLong()) * tick
            }
            .groupBy({ it.first }, { it.second })
            .mapValues { it.value.sum() }
    }

    private fun pacedWriter(directory: File, video: VideoFormat, segments: MutableList<Segment>) =
        SegmentWriter(
            SegmentFolder(directory),
            video,
            audio = false,
            onSegment = { segments += it },
            onFailure = { throw it },
        )

    private fun startPaced(
        renderer: GlFrameRenderer,
        writer: SegmentWriter,
        width: Int,
        height: Int,
    ) {
        renderer.encodeInto(writer, width, height, held = false)
    }
}
