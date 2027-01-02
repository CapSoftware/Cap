package so.cap.mobile.features.studio

import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import androidx.core.graphics.createBitmap
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import java.io.File
import kotlin.math.abs
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.MainScope
import kotlinx.coroutines.cancel
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import so.cap.kit.BackgroundConfiguration
import so.cap.kit.EditRange
import so.cap.kit.HiddenArea
import so.cap.kit.HideBox
import so.cap.kit.HideKey
import so.cap.kit.HideStyle
import so.cap.kit.Rgb
import so.cap.kit.StudioProject
import so.cap.kit.StudioRecording
import so.cap.kit.StudioTrack
import so.cap.kit.ZoomSegment
import so.cap.mobile.CapApplication
import so.cap.mobile.FreshAppState
import so.cap.mobile.pictureVideo
import so.cap.mobile.recordedVideo

/** Six colours that must not move when an export goes from copied pictures to drawn ones. */
@RunWith(AndroidJUnit4::class)
class ExportColoursTest {
    @get:Rule(order = FreshAppState.OUTERMOST) val fresh = FreshAppState()

    private val app = ApplicationProvider.getApplicationContext<CapApplication>()
    private val colours =
        listOf(
            Color.rgb(71, 133, 255),
            Color.rgb(52, 199, 89),
            Color.rgb(255, 59, 48),
            Color.rgb(102, 208, 97),
            Color.rgb(175, 82, 222),
            Color.rgb(0, 255, 0),
        )
    private val stretches = listOf(patches() to LENGTH * 1_000L)

    @Test
    fun coloursStayTheSameAtEveryKindOfJoin() {
        assertSteady(recordedVideo(app, "patches", WIDTH, HEIGHT, stretches))
    }

    @Test
    fun coloursStayTheSameInAnOlderRecordingThatSaysNothingOfThem() {
        assertSteady(
            pictureVideo(app, "older-patches", WIDTH, HEIGHT, stretches, asRecorded = true)
        )
    }

    private fun assertSteady(recording: File) {
        val recorded = seen(recording, listOf(1.0)).single()
        val box = HideBox(0.0, 0.0, 0.1, 0.04)
        val hidden =
            HiddenArea("name", 2.6, 3.4, listOf(HideKey(2.6, box)), HideStyle.SOLID, Rgb(0, 0, 0))
        val edits =
            mapOf(
                "zoom" to project(zooms = listOf(ZoomSegment(1.1, 2.6))),
                "hidden" to project(hidden = listOf(hidden)),
                "trim" to project(clips = listOf(EditRange(0.7, 2.5), EditRange(3.3, 5.4))),
                "drawn" to project(padding = 4.0),
            )
        for ((name, edit) in edits) {
            val out = export(recording, edit, name)
            val times = (1 until (edit.timeline.outputDuration * 30).toInt()).map { it / 30.0 }
            for ((time, picture) in times.zip(seen(out, times))) {
                for ((expected, actual) in recorded.zip(picture)) {
                    assertTrue(
                        "$name at $time: ${Integer.toHexString(actual)} " +
                            "for ${Integer.toHexString(expected)}",
                        away(expected, actual) <= SLACK,
                    )
                }
            }
        }
    }

    private fun patches(): Bitmap =
        createBitmap(WIDTH, HEIGHT).also { bitmap ->
            val canvas = Canvas(bitmap)
            colours.forEachIndexed { index, colour ->
                val left = index % 2 * WIDTH / 2f
                val top = index / 2 * HEIGHT / 3f
                val paint = Paint().apply { color = colour }
                canvas.drawRect(left, top, left + WIDTH / 2f, top + HEIGHT / 3f + 1, paint)
            }
        }

    /** Every patch at each of [times], from the video's own numbers and what it says of them. */
    private fun seen(file: File, times: List<Double>): List<List<Int>> {
        val sampler = FrameSampler(WIDTH, HEIGHT)
        val pictures = mutableListOf<List<Int>>()
        checkNotNull(FrameDecoder.open(file, spare = false)).use { decoder ->
            decoder.read(
                LongArray(times.size) { (times[it] * 1_000_000).toLong() + 1_000 },
                0,
                sampler,
                { true },
            ) { _, frame ->
                pictures +=
                    colours.indices.map {
                        frame.getPixel(
                            WIDTH * (1 + it % 2 * 2) / 4,
                            HEIGHT * (1 + it / 2 * 2) / 6,
                        )
                    }
            }
        }
        assertEquals(times.size, pictures.size)
        return pictures
    }

    private fun away(expected: Int, actual: Int): Int =
        maxOf(
            abs(Color.red(expected) - Color.red(actual)),
            abs(Color.green(expected) - Color.green(actual)),
            abs(Color.blue(expected) - Color.blue(actual)),
        )

    private fun project(
        clips: List<EditRange> = listOf(EditRange(0.0, LENGTH.toDouble())),
        zooms: List<ZoomSegment> = emptyList(),
        hidden: List<HiddenArea> = emptyList(),
        padding: Double = 0.0,
    ) =
        StudioProject(
            id = "colours",
            title = "Colours",
            createdAt = 0,
            recording = StudioRecording(LENGTH.toDouble(), StudioTrack(WIDTH, HEIGHT)),
            clips = clips,
            zoomSegments = zooms,
            hidden = hidden,
            background = BackgroundConfiguration(padding = padding, rounding = 0.0),
        )

    private fun export(recording: File, project: StudioProject, name: String): File {
        val out = File(app.cacheDir, "colours-$name.mp4")
        val result = CompletableDeferred<StudioExportResult>()
        val scope = MainScope()
        InstrumentationRegistry.getInstrumentation().runOnMainSync {
            startStudioExport(
                app,
                project,
                recording,
                null,
                ExportQuality.FULL_HD,
                motionBlur = false,
                captions = null,
                out,
                scope,
                onProgress = {},
                onFinished = { result.complete(it) },
            )
        }
        assertEquals(StudioExportResult.Done(out), runBlocking { result.await() })
        scope.cancel()
        return out
    }

    private companion object {
        const val WIDTH = 360
        const val HEIGHT = 800
        const val LENGTH = 6

        /** What compressing a colour again can cost it. */
        const val SLACK = 2
    }
}
