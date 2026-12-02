package so.cap.mobile

import android.graphics.Bitmap
import android.graphics.Color
import android.net.Uri
import androidx.core.graphics.createBitmap
import androidx.media3.common.C
import androidx.media3.common.MediaItem
import androidx.media3.common.MimeTypes
import androidx.media3.common.util.UnstableApi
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
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import so.cap.kit.InsetSpan
import so.cap.kit.Rgb
import so.cap.kit.ScreenInsets
import so.cap.kit.StudioProject
import so.cap.kit.StudioRecording
import so.cap.kit.StudioTrack
import so.cap.mobile.services.StudioAssembly

@UnstableApi
@RunWith(AndroidJUnit4::class)
class StudioBarTest {
    private val app = ApplicationProvider.getApplicationContext<CapApplication>()
    private val portrait = ScreenInsets(360, 800, 40, emptyList())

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
                    DefaultEncoderFactory.Builder(app)
                        .setRequestedVideoEncoderSettings(
                            VideoEncoderSettings.Builder().setiFrameIntervalSeconds(2f).build()
                        )
                        .build()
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
