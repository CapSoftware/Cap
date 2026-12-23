package so.cap.mobile.features.edit

import android.graphics.Color
import android.graphics.PixelFormat
import android.media.ImageReader
import android.os.Handler
import android.os.HandlerThread
import androidx.media3.common.C
import androidx.media3.common.util.Size
import androidx.media3.common.util.UnstableApi
import androidx.media3.exoplayer.Renderer
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import java.util.concurrent.ConcurrentLinkedQueue
import kotlin.math.abs
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import okhttp3.OkHttpClient
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import so.cap.kit.EditRange
import so.cap.kit.EditTimeline
import so.cap.kit.HiddenArea
import so.cap.kit.HideBox
import so.cap.kit.HideKey
import so.cap.kit.HideStyle
import so.cap.kit.Rgb
import so.cap.mobile.CapApplication
import so.cap.mobile.solidVideo

@UnstableApi
@RunWith(AndroidJUnit4::class)
class HidePreviewTest {
    private val app = ApplicationProvider.getApplicationContext<CapApplication>()
    private val instrumentation = InstrumentationRegistry.getInstrumentation()

    /** The private part of this recording is yellow and is covered in green, frame for frame. */
    private val area =
        HiddenArea(
            "a",
            1.0,
            2.0,
            listOf(HideKey(1.0, HideBox(0.0, 0.0, 1.0, 1.0), placed = true)),
            HideStyle.SOLID,
            Rgb(0, 255, 0),
        )

    @Test
    fun aPlayingPreviewNeverShowsWhatIsHiddenAndCoversNothingElse() {
        val seen = played(EditTimeline(4.0, listOf(EditRange(0.0, 4.0))))
        assertEquals(listOf("magenta", "green", "blue"), seen)
    }

    @Test
    fun cutsAndClipSpeedsKeepTheCoverOnItsFrames() {
        val seen =
            played(
                EditTimeline(
                    4.0,
                    listOf(
                        EditRange(0.0, 0.5),
                        EditRange(0.7, 1.3, 2.0),
                        EditRange(1.6, 2.4, 0.5),
                        EditRange(3.0, 3.4),
                    ),
                )
            )
        assertEquals(listOf("magenta", "green", "blue"), seen)
    }

    private fun played(timeline: EditTimeline): List<String> {
        val video =
            solidVideo(
                app,
                "private",
                360,
                640,
                listOf(Color.MAGENTA to 1_000L, Color.YELLOW to 1_000L, Color.BLUE to 2_000L),
            )
        val colours = ConcurrentLinkedQueue<String>()
        val finished = CompletableDeferred<Unit>()
        val thread = HandlerThread("frames").apply { start() }
        val screen = ImageReader.newInstance(360, 640, PixelFormat.RGBA_8888, 4)
        screen.setOnImageAvailableListener(
            { reader ->
                reader.acquireNextImage()?.use { image ->
                    val plane = image.planes[0]
                    val at =
                        image.height / 2 * plane.rowStride + image.width / 2 * plane.pixelStride
                    colours +=
                        name(
                            plane.buffer.get(at).toInt() and 255,
                            plane.buffer.get(at + 1).toInt() and 255,
                            plane.buffer.get(at + 2).toInt() and 255,
                        )
                }
            },
            Handler(thread.looper),
        )
        lateinit var preview: EditorPreview
        instrumentation.runOnMainSync {
            preview =
                EditorPreview(
                    app,
                    OkHttpClient(),
                    video.toURI().toString(),
                    object : PreviewListener {
                        override fun played(output: Double) = Unit

                        override fun ended() {
                            finished.complete(Unit)
                        }

                        override fun previewFailed() {
                            finished.completeExceptionally(IllegalStateException("Preview failed"))
                        }

                        override fun previewShown() = Unit
                    },
                    duration = 4.0,
                )
            preview.player.setVideoSurface(screen.surface)
            // A bare surface has no size for effects to draw at, where the app's views have one.
            for (index in 0 until preview.player.rendererCount) {
                if (preview.player.getRendererType(index) == C.TRACK_TYPE_VIDEO)
                    preview.player
                        .createMessage(preview.player.getRenderer(index))
                        .setType(Renderer.MSG_SET_VIDEO_OUTPUT_RESOLUTION)
                        .setPayload(Size(360, 640))
                        .send()
            }
            preview.hidden = listOf(area)
            preview.show(timeline, 0.0)
            preview.play()
        }
        try {
            runBlocking { withTimeout(60_000) { finished.await() } }
        } finally {
            instrumentation.runOnMainSync { preview.release() }
            thread.quitSafely()
            thread.join()
            screen.close()
        }
        assertTrue("only ${colours.size} frames", colours.size > 20)
        return colours.fold(emptyList()) { runs, colour ->
            if (runs.lastOrNull() == colour) runs else runs + colour
        }
    }

    private fun name(red: Int, green: Int, blue: Int): String =
        listOf(
                "magenta" to listOf(255, 0, 255),
                "yellow" to listOf(255, 255, 0),
                "blue" to listOf(0, 0, 255),
                "green" to listOf(0, 255, 0),
            )
            .minBy { (_, colour) ->
                abs(colour[0] - red) + abs(colour[1] - green) + abs(colour[2] - blue)
            }
            .first
}
