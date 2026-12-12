package so.cap.mobile

import android.graphics.Bitmap
import android.graphics.Color
import android.net.Uri
import android.util.Log
import androidx.core.graphics.createBitmap
import androidx.media3.common.C
import androidx.media3.common.MediaItem
import androidx.media3.common.MimeTypes
import androidx.media3.common.util.UnstableApi
import androidx.media3.effect.BitmapOverlay
import androidx.media3.transformer.Composition
import androidx.media3.transformer.DefaultEncoderFactory
import androidx.media3.transformer.EditedMediaItem
import androidx.media3.transformer.EditedMediaItemSequence
import androidx.media3.transformer.ExportException
import androidx.media3.transformer.ExportResult
import androidx.media3.transformer.Transformer
import androidx.media3.transformer.VideoEncoderSettings
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import java.io.File
import kotlin.math.abs
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import so.cap.kit.BackgroundConfiguration
import so.cap.kit.DeviceStyle
import so.cap.kit.InsetSpan
import so.cap.kit.Rgb
import so.cap.kit.ScreenInsets
import so.cap.kit.StudioLayout
import so.cap.kit.StudioProject
import so.cap.kit.StudioRecording
import so.cap.kit.StudioSize
import so.cap.kit.StudioTrack
import so.cap.mobile.features.studio.ExportQuality
import so.cap.mobile.features.studio.StudioEncoderFactory
import so.cap.mobile.features.studio.deviceOverlay
import so.cap.mobile.services.StudioAssembly

@UnstableApi
@RunWith(AndroidJUnit4::class)
class StudioBarTest {
    @get:Rule(order = FreshAppState.OUTERMOST) val fresh = FreshAppState()

    private val app = ApplicationProvider.getApplicationContext<CapApplication>()
    private val portrait = ScreenInsets(360, 800, 40, emptyList())
    private val phone = ScreenInsets(1080, 2400, 120, emptyList())

    @Test
    fun everyStretchTakesItsBarColourFromItsOwnFirstFrame() {
        val video = clip(listOf(Color.RED to 2_200L, Color.GREEN to 2_800L))
        val draft =
            project(
                StudioTrack(360, 800),
                listOf(InsetSpan(0.0, portrait), InsetSpan(2.2, portrait)),
            )

        val colours = StudioAssembly.withBarColors(draft, video).map { it.barColor }

        assertNear(Rgb(255, 0, 0), colours[0])
        assertNear(Rgb(0, 255, 0), colours[1])
    }

    @Test
    fun manyTurnsShareOneSmallBarPerDistinctLook() {
        val landscape = ScreenInsets(2400, 1080, 72, emptyList())
        val spans =
            (0 until 20).map { turn ->
                InsetSpan(
                    turn * 2.0,
                    if (turn % 2 == 0) phone else landscape,
                    Rgb(turn * 10, 0, 0),
                )
            }
        val holeOnly = DeviceStyle(frame = true, punchHole = true, cleanStatusBar = false)
        val cleanBar = DeviceStyle(frame = true, punchHole = true, cleanStatusBar = true)
        val measured =
            listOf(holeOnly, cleanBar).map { style ->
                val project =
                    project(StudioTrack(1080, 2400), spans)
                        .copy(background = BackgroundConfiguration(device = style))
                val (width, height) =
                    StudioLayout.exportSize(
                        StudioLayout.baseSize(project),
                        ExportQuality.HD.longEdge,
                        ExportQuality.HD.shortEdge,
                    )
                val frame =
                    StudioLayout.frame(project, StudioSize(width.toDouble(), height.toDouble()))
                val overlay = deviceOverlay(app, project, frame, width, height) as BitmapOverlay
                val bitmaps = spans.map { overlay.getBitmap(((it.start + 1) * 1_000_000).toLong()) }
                val distinct = bitmaps.distinctBy { System.identityHashCode(it) }
                val bytes = distinct.sumOf { it.allocationByteCount.toLong() }
                Log.i(
                    "CapOverlay",
                    "${style.cleanStatusBar}: ${distinct.size} bitmaps, $bytes bytes, frame ${width}x$height",
                )
                Triple(distinct.size, bytes, width.toLong() * height * 4)
            }
        val (holeBitmaps, holeBytes, fullFrame) = measured[0]
        assertEquals(2, holeBitmaps)
        assertTrue("$holeBytes", holeBytes < fullFrame / 4)
        val (barBitmaps, barBytes, _) = measured[1]
        assertEquals(20, barBitmaps)
        assertTrue("$barBytes", barBytes < 2 * fullFrame)
    }

    private fun project(track: StudioTrack, spans: List<InsetSpan>) =
        StudioProject(
            id = "bars",
            title = "Bars",
            createdAt = 0,
            recording = StudioRecording(40.0, track, insets = spans),
        )

    private fun clip(stretches: List<Pair<Int, Long>>): File {
        val items = stretches.mapIndexed { index, (colour, millis) ->
            val file = File(app.cacheDir, "stretch-$index.png")
            val image = createBitmap(360, 800)
            image.eraseColor(Color.GRAY)
            for (y in 0 until 40) for (x in 0 until 360) image.setPixel(x, y, colour)
            file.outputStream().use { image.compress(Bitmap.CompressFormat.PNG, 100, it) }
            EditedMediaItem.Builder(
                    MediaItem.Builder()
                        .setUri(Uri.fromFile(file))
                        .setImageDurationMs(millis)
                        .build()
                )
                .setFrameRate(30)
                .build()
        }
        val out = File(app.cacheDir, "stretches.mp4").apply { delete() }
        val done = CompletableDeferred<ExportException?>()
        InstrumentationRegistry.getInstrumentation().runOnMainSync {
            Transformer.Builder(app)
                .setVideoMimeType(MimeTypes.VIDEO_H264)
                .setEncoderFactory(
                    StudioEncoderFactory(
                        DefaultEncoderFactory.Builder(app)
                            .setRequestedVideoEncoderSettings(
                                VideoEncoderSettings.Builder().setiFrameIntervalSeconds(2f).build()
                            )
                            .build()
                    )
                )
                .addListener(
                    object : Transformer.Listener {
                        override fun onCompleted(composition: Composition, result: ExportResult) {
                            done.complete(null)
                        }

                        override fun onError(
                            composition: Composition,
                            result: ExportResult,
                            exception: ExportException,
                        ) {
                            done.complete(exception)
                        }
                    }
                )
                .build()
                .start(
                    Composition.Builder(
                            EditedMediaItemSequence.Builder(setOf(C.TRACK_TYPE_VIDEO))
                                .addItems(items)
                                .build()
                        )
                        .build(),
                    out.path,
                )
        }
        runBlocking { done.await() }?.let { throw it }
        return out
    }

    private fun assertNear(expected: Rgb, actual: Rgb?) {
        val colour = checkNotNull(actual)
        assertTrue(
            "$colour vs $expected",
            abs(colour.red - expected.red) < 40 &&
                abs(colour.green - expected.green) < 40 &&
                abs(colour.blue - expected.blue) < 40,
        )
    }
}
