package so.cap.mobile

import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import android.graphics.Typeface
import android.media.MediaExtractor
import android.media.MediaFormat
import android.media.MediaMetadataRetriever
import android.util.Log
import androidx.core.graphics.createBitmap
import androidx.media3.common.util.UnstableApi
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import java.io.File
import kotlin.math.abs
import kotlin.math.max
import kotlin.math.roundToInt
import kotlin.math.roundToLong
import kotlin.math.sqrt
import kotlin.random.Random
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.MainScope
import kotlinx.coroutines.cancel
import kotlinx.coroutines.runBlocking
import org.junit.After
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import so.cap.kit.BackgroundConfiguration
import so.cap.kit.BackgroundSource
import so.cap.kit.EditRange
import so.cap.kit.HiddenArea
import so.cap.kit.HideBox
import so.cap.kit.HideCover
import so.cap.kit.HideFollowing
import so.cap.kit.HideKey
import so.cap.kit.HideStyle
import so.cap.kit.Rgb
import so.cap.kit.StudioProject
import so.cap.kit.StudioRecording
import so.cap.kit.StudioTrack
import so.cap.mobile.features.studio.ExportQuality
import so.cap.mobile.features.studio.FollowedFrames
import so.cap.mobile.features.studio.HideShader
import so.cap.mobile.features.studio.StillPainter
import so.cap.mobile.features.studio.StudioExportResult
import so.cap.mobile.features.studio.readLuma
import so.cap.mobile.features.studio.startStudioExport

@UnstableApi
@RunWith(AndroidJUnit4::class)
class HideTest {
    @get:Rule(order = FreshAppState.OUTERMOST) val fresh = FreshAppState()

    private val app = ApplicationProvider.getApplicationContext<CapApplication>()
    private val box = HideBox(0.2, 0.4, 0.45, 0.05)

    @After
    fun removeProjects() {
        app.services.studioProjects.removeAll()
    }

    private fun area(style: HideStyle, at: HideBox = box) =
        HiddenArea("a", 0.0, 60.0, listOf(HideKey(0.0, at, placed = true)), style, Rgb(9, 99, 199))

    private fun page(): Bitmap = createBitmap(WIDTH, HEIGHT).also { drawList(it, Random(1)) }

    @Test
    fun nothingOutsideTheBoxChangesAndTheTextInsideIsGone() {
        val picture = page()
        val before = picture.pixels()
        StillPainter().use { painter ->
            for (style in HideStyle.entries) {
                val after = painter.paint(picture, listOf(HideCover(area(style), box))).pixels()
                val margin = max(2f, WIDTH * 0.003f).toInt() + 1
                val left = (box.x * WIDTH).roundToInt()
                val right = (box.right * WIDTH).roundToInt()
                val top = (box.y * HEIGHT).roundToInt()
                val bottom = (box.bottom * HEIGHT).roundToInt()
                val colours = HashSet<Int>()
                for (y in 0 until HEIGHT) {
                    for (x in 0 until WIDTH) {
                        val index = y * WIDTH + x
                        val outside =
                            x < left - margin ||
                                x >= right + margin ||
                                y < top - margin ||
                                y >= bottom + margin
                        if (outside) assertEquals("$style at $x, $y", before[index], after[index])
                        else if (x in left until right && y in top until bottom)
                            colours += after[index]
                    }
                }
                if (style == HideStyle.SOLID) assertEquals(setOf(Color.rgb(9, 99, 199)), colours)
                assertTrue(
                    "$style shows the text through",
                    abs(likeness(before, after, left, top, right, bottom)) < 0.25,
                )
            }
        }
    }

    /**
     * What someone could do with an exported frame: cover every number it might be in the same way
     * and see which looks most like it. They know everything but the noise.
     */
    @Test
    fun aNumberUnderTheBoxCannotBeGuessedByCoveringEveryGuess() {
        val random = Random(7)
        val guesses = (0 until 10).map { digit -> number("4${digit}1${9 - digit}") }
        val number = HideBox(0.25, 0.44, 0.24, 0.05)
        for (style in listOf(HideStyle.BLUR, HideStyle.PIXELATE)) {
            val covered = listOf(HideCover(area(style, number), number))
            val known = StillPainter {
                HideShader(ByteArray(1024) { 127 })
            }
                .use { attacker ->
                    guesses.map { attacker.paint(it, covered).pixels() }
                }
            var right = 0
            repeat(ATTEMPTS) {
                val secret = random.nextInt(10)
                val seen = StillPainter {
                    HideShader(HideShader.newNoise())
                }
                    .use { it.paint(guesses[secret], covered).pixels() }
                val guess =
                    known.indices.minBy { index ->
                        seen.indices.sumOf { distance(seen[it], known[index][it]).toLong() }
                    }
                if (guess == secret) right++
            }
            Log.i(TAG, "attack $style: $right of $ATTEMPTS right, chance is ${ATTEMPTS / 10}")
            assertTrue("$style gave away $right of $ATTEMPTS", right <= ATTEMPTS * 0.3)
        }
    }

    private fun number(text: String): Bitmap {
        val picture = createBitmap(WIDTH, HEIGHT)
        val canvas = Canvas(picture)
        canvas.drawColor(Color.WHITE)
        val paint = Paint(Paint.ANTI_ALIAS_FLAG)
        paint.typeface = Typeface.MONOSPACE
        paint.textSize = 40f
        canvas.drawText(text, 0.27f * WIDTH, 0.475f * HEIGHT, paint)
        return picture
    }

    @Test
    fun aRowStaysCoveredThroughAScrollInTheExportedVideo() {
        val projects = app.services.studioProjects
        val id = projects.create()
        val screen = projects.screen(id)
        val scroll = { time: Double ->
            (420 - 420 * kotlin.math.cos(time * Math.PI / SECONDS * 2)).roundToInt()
        }
        listVideo(screen, 3 * HEIGHT / LIST_ROW, SECONDS, scroll)
        val row = 9
        fun place(time: Double) =
            HideBox(
                0.2,
                (row * LIST_ROW + 12.0 - scroll(time)) / HEIGHT,
                0.5,
                72.0 / HEIGHT,
            )
        val drawn =
            HiddenArea(
                "a",
                0.0,
                SECONDS.toDouble(),
                listOf(HideKey(0.0, place(0.0), placed = true)),
            )
        val started = System.nanoTime()
        val followed = runBlocking {
            HideFollowing.follow(drawn, FollowedFrames(screen, CoroutineScope(Dispatchers.IO)))
        }
        Log.i(TAG, "followed $SECONDS s in ${(System.nanoTime() - started) / 1_000_000} ms")
        val hidden = drawn.following(EditRange(0.0, SECONDS.toDouble()), followed)
        assertTrue(hidden.lost.toString(), hidden.lost.isEmpty())

        val project =
            StudioProject(
                id = id,
                title = "Hidden",
                createdAt = 0,
                recording = StudioRecording(SECONDS.toDouble(), StudioTrack(WIDTH, HEIGHT)),
                clips =
                    listOf(
                        EditRange(0.0, 0.7333),
                        EditRange(0.9012, 1.2),
                        EditRange(2.1, SECONDS.toDouble()),
                    ),
                background =
                    BackgroundConfiguration(
                        BackgroundSource.None,
                        0.0,
                        rounding = 0.0,
                        shadow = 0.0,
                    ),
            )
        val open = export(project, "open.mp4")
        for (style in HideStyle.entries) {
            val covered =
                export(project.copy(hidden = listOf(hidden.copy(style = style))), "$style.mp4")
            val worst = compare(project, open, covered, ::place)
            Log.i(TAG, "$style $worst")
            assertTrue("$style $worst", worst.outside < 3.0)
            assertTrue("$style $worst", worst.likeness < 0.3)
        }
    }

    @Test
    fun framesForFollowingAreTheRecordingsOwnInEitherDirection() {
        val screen = File(app.cacheDir, "list.mp4")
        listVideo(screen, 3 * HEIGHT / LIST_ROW, 5) { (it * 60).roundToInt() }
        runBlocking {
            val all = buildList { readLuma(screen, 270) { add(it) } }
            assertEquals(150, all.size)
            val frames = FollowedFrames(screen, CoroutineScope(Dispatchers.IO))
            suspend fun read(from: Double, to: Double, backwards: Boolean) = buildList {
                frames.read(from, to, backwards) { add(it) }
            }
            for ((from, to) in listOf(0.0 to 5.0, 1.31 to 3.62, 2.21 to 2.22, 4.0 to 9.0)) {
                val first = all.indexOfLast { it.time <= from }
                val wanted = all.subList(first, all.size).takeWhile { it.time <= to }
                val forwards = read(from, to, false)
                assertEquals(wanted.map { it.time }, forwards.map { it.time })
                for ((one, other) in wanted.zip(forwards)) assertArrayEquals(one.luma, other.luma)
                assertEquals(
                    wanted.map { it.time }.reversed(),
                    read(from, to, true).map { it.time },
                )
            }
        }
    }

    private data class Worst(val outside: Double, val likeness: Double, val frames: Int)

    private fun compare(
        project: StudioProject,
        open: File,
        covered: File,
        place: (Double) -> HideBox,
    ): Worst {
        var outside = 0.0
        var likeness = 0.0
        val times = sampleTimes(covered)
        assertEquals(sampleTimes(open), times)
        MediaMetadataRetriever().use { before ->
            before.setDataSource(open.path)
            MediaMetadataRetriever().use { after ->
                after.setDataSource(covered.path)
                for ((index, output) in times.withIndex()) {
                    val shown = checkNotNull(before.getFrameAtIndex(index))
                    val hidden = checkNotNull(after.getFrameAtIndex(index))
                    val at = place(recordedAt(project, output))
                    val width = shown.width
                    val height = shown.height
                    val a = shown.pixels()
                    val b = hidden.pixels()
                    val left = (at.x * width).roundToInt()
                    val right = (at.right * width).roundToInt()
                    val top = (at.y * height).roundToInt().coerceIn(0, height)
                    val bottom = (at.bottom * height).roundToInt().coerceIn(0, height)
                    var sum = 0L
                    var count = 0
                    for (y in 0 until height) {
                        for (x in 0 until width) {
                            if (x in left - 24..right + 24 && y in top - 24..bottom + 24) continue
                            sum += distance(a[y * width + x], b[y * width + x])
                            count++
                        }
                    }
                    outside = max(outside, sum / 3.0 / count)
                    if (bottom - top > 20)
                        likeness =
                            max(likeness, abs(likeness(a, b, left, top, right, bottom, width)))
                }
            }
        }
        return Worst(outside, likeness, times.size)
    }

    private fun recordedAt(project: StudioProject, outputUs: Long): Double {
        var left = outputUs
        for (clip in project.clips) {
            val start = (clip.start * 1000).roundToLong() * 1000
            val length = (clip.end * 1000).roundToLong() * 1000 - start
            if (left < length) return (start + left) / 1_000_000.0
            left -= length
        }
        error("$outputUs is after the end")
    }

    private fun sampleTimes(file: File): List<Long> {
        val extractor = MediaExtractor()
        extractor.setDataSource(file.path)
        val track =
            (0 until extractor.trackCount).first {
                extractor.getTrackFormat(it).getString(MediaFormat.KEY_MIME)!!.startsWith("video")
            }
        extractor.selectTrack(track)
        val times = mutableListOf<Long>()
        do times += extractor.sampleTime while (extractor.advance())
        extractor.release()
        return times.sorted()
    }

    private fun export(project: StudioProject, name: String): File {
        val out = File(app.cacheDir, name)
        val result = CompletableDeferred<StudioExportResult>()
        val scope = MainScope()
        InstrumentationRegistry.getInstrumentation().runOnMainSync {
            startStudioExport(
                app,
                project,
                app.services.studioProjects.screen(project.id),
                null,
                ExportQuality.HD,
                false,
                null,
                out,
                scope,
                onProgress = {},
                onFinished = { result.complete(it) },
            )
        }
        val finished = runBlocking { result.await() }
        scope.cancel()
        assertTrue(finished.toString(), finished is StudioExportResult.Done)
        return out
    }

    private fun Bitmap.pixels(): IntArray =
        IntArray(width * height).also { getPixels(it, 0, width, 0, 0, width, height) }

    private fun distance(a: Int, b: Int): Int =
        abs(Color.red(a) - Color.red(b)) +
            abs(Color.green(a) - Color.green(b)) +
            abs(Color.blue(a) - Color.blue(b))

    /** How well the fine detail of one picture predicts the other's inside a box, from 0 to 1. */
    private fun likeness(
        a: IntArray,
        b: IntArray,
        left: Int,
        top: Int,
        right: Int,
        bottom: Int,
        width: Int = WIDTH,
    ): Double {
        fun edge(pixels: IntArray, index: Int) =
            (Color.green(pixels[index]) - Color.green(pixels[index - 2])).toDouble()
        var ab = 0.0
        var aa = 0.0
        var bb = 0.0
        for (y in top until bottom) {
            for (x in left + 2 until right) {
                val p = edge(a, y * width + x)
                val q = edge(b, y * width + x)
                ab += p * q
                aa += p * p
                bb += q * q
            }
        }
        return if (aa == 0.0 || bb == 0.0) 0.0 else ab / sqrt(aa * bb)
    }

    private companion object {
        const val TAG = "HideTest"
        const val WIDTH = LIST_WIDTH
        const val HEIGHT = LIST_HEIGHT
        const val SECONDS = 4
        const val ATTEMPTS = 60
    }
}
