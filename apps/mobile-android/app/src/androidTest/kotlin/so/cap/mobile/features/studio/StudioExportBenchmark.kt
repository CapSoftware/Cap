package so.cap.mobile.features.studio

import android.media.MediaMetadataRetriever
import android.os.Debug
import android.os.SystemClock
import android.util.Log
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import java.io.File
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit
import kotlin.math.max
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.MainScope
import kotlinx.coroutines.cancel
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import so.cap.kit.BackgroundConfiguration
import so.cap.kit.BackgroundSource
import so.cap.kit.CaptionSettings
import so.cap.kit.CaptionStyle
import so.cap.kit.CaptionTrack
import so.cap.kit.EditRange
import so.cap.kit.HiddenArea
import so.cap.kit.HideBox
import so.cap.kit.HideKey
import so.cap.kit.SpokenWord
import so.cap.kit.StudioProject
import so.cap.kit.StudioRecording
import so.cap.kit.StudioTrack
import so.cap.kit.ZoomSegment
import so.cap.mobile.CapApplication

/**
 * Exports a 60 s 1080 x 2400 recording six ways and logs time, memory and size under `CapExport`.
 * Runs only when asked for: `am instrument -e capBenchmark after -e class
 * ...StudioExportBenchmark`. The files stay in the app's external files directory for a frame by
 * frame comparison.
 */
@RunWith(AndroidJUnit4::class)
class StudioExportBenchmark {
    private val arguments = InstrumentationRegistry.getArguments()
    private val app = ApplicationProvider.getApplicationContext<CapApplication>()
    private val directory by lazy {
        File(app.getExternalFilesDir(null), "bench").apply { mkdirs() }
    }
    private val screen by lazy { File(directory, "screen.mp4") }
    private val camera by lazy { File(directory, "camera.mp4") }

    private val plain =
        StudioProject(
            id = "bench",
            title = "Benchmark",
            createdAt = 0,
            recording =
                StudioRecording(
                    duration = SECONDS.toDouble(),
                    screen = StudioTrack(1080, 2400),
                    microphone = true,
                ),
            background =
                BackgroundConfiguration(
                    BackgroundSource.None,
                    padding = 0.0,
                    rounding = 0.0,
                    shadow = 0.0,
                ),
        )

    private val styled = plain.copy(background = BackgroundConfiguration())

    private val everything =
        styled.copy(
            recording =
                styled.recording.copy(
                    camera = StudioTrack(720, 720),
                    cameraOffset = 0.05,
                    cameraDuration = SECONDS - 0.05,
                ),
            zoomSegments =
                listOf(4.0, 15.0, 28.0, 41.0, 53.0).map {
                    ZoomSegment(it, it + 4, amount = 2.0, x = 0.4, y = 0.35)
                },
            captions = CaptionSettings(enabled = true, style = CaptionStyle.CLEAN),
        )

    @Before
    fun onlyWhenAsked() {
        assumeTrue(arguments.getString("capBenchmark") != null)
        val recording = BenchmarkRecording(1080, 2400, SECONDS)
        if (!screen.isFile) recording.writeScreen(screen)
        if (!camera.isFile) recording.writeCamera(camera)
    }

    @Test fun aNoEdits() = measure("a-no-edits", plain)

    @Test
    fun bTrimsOnly() =
        measure(
            "b-trims",
            plain.copy(
                clips = listOf(EditRange(0.0, 12.35), EditRange(15.2, 31.7), EditRange(36.05, 59.9))
            ),
        )

    @Test
    fun eFewZooms() =
        measure(
            "e-zooms",
            plain.copy(
                zoomSegments =
                    listOf(9.3 to 12.8, 25.1 to 28.4, 47.6 to 51.2).map { (start, end) ->
                        ZoomSegment(start, end, amount = 1.8, x = 0.4, y = 0.35)
                    }
            ),
        )

    @Test
    fun fHiddenArea() =
        measure(
            "f-hidden",
            plain.copy(
                hidden =
                    listOf(
                        HiddenArea(
                            "area",
                            20.4,
                            26.9,
                            listOf(HideKey(20.4, HideBox(0.1, 0.4, 0.8, 0.12))),
                        )
                    )
            ),
        )

    @Test fun cBackground() = measure("c-background", styled)

    @Test
    fun dEverything() =
        measure(
            "d-everything",
            everything,
            CaptionTrack(
                List(150) { SpokenWord("word$it", it * 0.4, it * 0.4 + 0.35, 1.0) },
                everything.timeline,
            ),
        )

    private fun measure(name: String, project: StudioProject, captions: CaptionTrack? = null) {
        val label = checkNotNull(arguments.getString("capBenchmark"))
        val out = File(directory, "$label-$name.mp4")
        val runs = arguments.getString("capBenchmarkRuns")?.toInt() ?: 2
        repeat(runs) { run ->
            Runtime.getRuntime().gc()
            val before = pss()
            var peak = before
            val sampler = Executors.newSingleThreadScheduledExecutor()
            sampler.scheduleWithFixedDelay(
                { peak = max(peak, pss()) },
                0,
                250,
                TimeUnit.MILLISECONDS,
            )
            out.delete()
            val started = SystemClock.elapsedRealtimeNanos()
            export(project, captions, out)
            val wall = (SystemClock.elapsedRealtimeNanos() - started) / 1e9
            sampler.shutdown()
            sampler.awaitTermination(5, TimeUnit.SECONDS)
            val length = duration(out)
            Log.i(
                "CapExport",
                "$label $name run=$run wall=%.3f realtime=%.1fx peakMb=%d (+%d) size=%.2fMB length=%.3f"
                    .format(
                        wall,
                        length / wall,
                        peak / 1024,
                        (peak - before) / 1024,
                        out.length() / 1e6,
                        length,
                    ),
            )
        }
    }

    private fun pss(): Long = Debug.MemoryInfo().also(Debug::getMemoryInfo).totalPss.toLong()

    private fun duration(file: File): Double =
        MediaMetadataRetriever().use { reader ->
            reader.setDataSource(file.path)
            checkNotNull(reader.extractMetadata(MediaMetadataRetriever.METADATA_KEY_DURATION))
                .toLong() / 1000.0
        }

    private fun export(project: StudioProject, captions: CaptionTrack?, out: File) {
        val result = CompletableDeferred<StudioExportResult>()
        val scope = MainScope()
        InstrumentationRegistry.getInstrumentation().runOnMainSync {
            startStudioExport(
                app,
                project,
                screen,
                camera.takeIf { project.recording.camera != null },
                ExportQuality.FULL_HD,
                motionBlur = true,
                captions,
                out,
                scope,
                onProgress = {},
                onFinished = { result.complete(it) },
            )
        }
        val finished = runBlocking { result.await() }
        scope.cancel()
        assertTrue(finished.toString(), finished is StudioExportResult.Done)
    }

    private companion object {
        const val SECONDS = 60
    }
}
