package so.cap.mobile.features.edit

import android.graphics.Color
import android.os.SystemClock
import android.util.Log
import androidx.media3.common.PlaybackParameters
import androidx.media3.common.Player
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import java.io.File
import java.util.concurrent.ConcurrentLinkedQueue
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
import so.cap.mobile.CapApplication
import so.cap.mobile.solidVideo
import so.cap.mobile.withTone

@RunWith(AndroidJUnit4::class)
class EditorPreviewSpeedTest {
    private val app = ApplicationProvider.getApplicationContext<CapApplication>()
    private val instrumentation = InstrumentationRegistry.getInstrumentation()

    @Test
    fun eachClipPlaysAtItsOwnSpeedWithSound() =
        playsEveryClipAtItsSpeed(
            withTone(app, solidVideo(app, "speeds", 360, 640, listOf(Color.BLUE to 6_000L)), 6.0)
        )

    @Test
    fun eachClipPlaysAtItsOwnSpeedWithoutSound() =
        playsEveryClipAtItsSpeed(
            solidVideo(app, "quiet-speeds", 360, 640, listOf(Color.BLUE to 6_000L))
        )

    private fun playsEveryClipAtItsSpeed(video: File) {
        val timeline =
            EditTimeline(
                6.0,
                listOf(EditRange(0.0, 1.0), EditRange(1.0, 5.0, 4.0), EditRange(5.0, 5.5, 0.5)),
            )
        assertEquals(3.0, timeline.outputDuration, 1e-9)
        val positions = ConcurrentLinkedQueue<Pair<Long, Double>>()
        val speeds = ConcurrentLinkedQueue<Float>()
        val finished = CompletableDeferred<Unit>()
        lateinit var preview: EditorPreview
        instrumentation.runOnMainSync {
            preview =
                EditorPreview(
                    app,
                    OkHttpClient(),
                    video.toURI().toString(),
                    object : PreviewListener {
                        override fun played(output: Double) {
                            positions += SystemClock.elapsedRealtime() to output
                        }

                        override fun ended() {
                            finished.complete(Unit)
                        }

                        override fun previewFailed() {
                            finished.completeExceptionally(IllegalStateException("Preview failed"))
                        }

                        override fun previewShown() = Unit
                    },
                    duration = 6.0,
                )
            preview.player.addListener(
                object : Player.Listener {
                    override fun onPlaybackParametersChanged(parameters: PlaybackParameters) {
                        speeds += parameters.speed
                    }
                }
            )
            preview.show(timeline, 0.0)
            preview.play()
        }
        try {
            runBlocking { withTimeout(60_000) { finished.await() } }
        } finally {
            instrumentation.runOnMainSync { preview.release() }
        }
        val seen = positions.toList()
        Log.i("CapPreviewSpeed", "${video.name} ${seen.last().first - seen.first().first} ms $seen")
        assertEquals(listOf(4f, 0.5f), speeds.toList())
        assertTrue("$seen", seen.all { it.second <= timeline.outputDuration + 0.05 })
        seen.zipWithNext { a, b -> assertTrue("$a then $b", b.second >= a.second - 0.05) }
        assertTrue("$seen", seen.last().second > 2.8)
    }
}
