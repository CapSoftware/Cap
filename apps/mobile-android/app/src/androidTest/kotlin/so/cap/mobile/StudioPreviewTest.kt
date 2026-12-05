package so.cap.mobile

import android.content.Intent
import android.graphics.Bitmap
import android.graphics.Color
import android.net.Uri
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.test.ComposeTimeoutException
import androidx.compose.ui.test.hasAnyAncestor
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performSemanticsAction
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
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import java.io.File
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.runBlocking
import org.junit.After
import org.junit.Assert.fail
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import so.cap.kit.BackgroundConfiguration
import so.cap.kit.BackgroundSource
import so.cap.kit.Rgb
import so.cap.kit.StudioProject
import so.cap.kit.StudioRecording
import so.cap.kit.StudioTrack
import so.cap.mobile.features.studio.StudioEncoderFactory
import so.cap.mobile.services.StudioRecordingService

@UnstableApi
@RunWith(AndroidJUnit4::class)
class StudioPreviewTest {
    @get:Rule val compose = createEmptyComposeRule()

    private val app = ApplicationProvider.getApplicationContext<CapApplication>()
    private val automation = InstrumentationRegistry.getInstrumentation().uiAutomation
    private val relay =
        FixtureRelay(
            InstrumentationRegistry.getArguments().getString("capFixtureUrl")
                ?: "http://localhost:4310"
        )
    private lateinit var scenario: ActivityScenario<MainActivity>

    @Before
    fun openStudioMode() {
        app.services.studioProjects.removeAll()
        scenario =
            ActivityScenario.launch(
                Intent(app, MainActivity::class.java)
                    .putExtra(LaunchArguments.API_BASE_URL, relay.origin)
                    .putExtra(
                        LaunchArguments.DEBUG_SESSION,
                        "0f3a5c2e-6b4d-4a7f-9e1c-2d3b4a5c6d7e:user_richie",
                    )
            )
        compose.onNode(hasContentDescription("Studio Mode")).performClick()
    }

    @After
    fun close() {
        scenario.close()
        relay.close()
        app.services.vault.clear()
        app.services.studioProjects.removeAll()
    }

    @Test
    fun thePausedEditorAlwaysShowsTheCurrentScreenAndCameraFrames() {
        openProject(
            screen =
                video("screen", 360, 640, listOf(Color.MAGENTA to 2_000L, Color.YELLOW to 2_000L)),
            camera = video("camera", 360, 360, listOf(Color.GREEN to 4_000L)),
        )

        awaitPreview("on first open", Color.MAGENTA)

        compose.onNode(hasTestTag("studio-timeline")).performSemanticsAction(
            SemanticsActions.SetProgress
        ) {
            it(3f)
        }
        awaitPreview("after a seek", Color.YELLOW)

        compose.onNode(hasTestTag("studio-tool-background")).performClick()
        awaitPreview("with a panel open", Color.YELLOW)

        compose
            .onNode(hasText("Done") and hasAnyAncestor(hasTestTag("studio-panel")))
            .performClick()
        awaitPreview("after the panel closed", Color.YELLOW)
    }

    private fun openProject(screen: File, camera: File) {
        val projects = app.services.studioProjects
        val id = projects.create()
        screen.copyTo(projects.screen(id), overwrite = true)
        camera.copyTo(projects.camera(id), overwrite = true)
        projects.save(
            StudioProject(
                id = id,
                title = "Preview",
                createdAt = 0,
                recording =
                    StudioRecording(
                        duration = DURATION,
                        screen = StudioTrack(360, 640),
                        camera = StudioTrack(360, 360),
                        cameraOffset = CAMERA_OFFSET,
                        cameraDuration = DURATION - CAMERA_OFFSET,
                    ),
                background = BackgroundConfiguration(BackgroundSource.Color(Rgb(48, 48, 48))),
            )
        )
        StudioRecordingService.finished(id)
        compose.waitUntil(WAIT_MILLIS) {
            compose.onAllNodes(hasTestTag("studio-export")).fetchSemanticsNodes().isNotEmpty()
        }
    }

    private fun awaitPreview(moment: String, screen: Int) {
        var seen = ""
        try {
            compose.waitUntil(PREVIEW_MILLIS) {
                val shot = automation.takeScreenshot() ?: return@waitUntil false
                val screenShare = share(shot, screen)
                val cameraShare = share(shot, Color.GREEN)
                shot.recycle()
                seen = "screen ${"%.4f".format(screenShare)}, camera ${"%.4f".format(cameraShare)}"
                screenShare > SCREEN_SHARE && cameraShare > CAMERA_SHARE
            }
        } catch (timeout: ComposeTimeoutException) {
            fail("The paused preview went dark $moment: $seen")
        }
    }

    private fun share(shot: Bitmap, colour: Int): Double {
        var matching = 0
        var total = 0
        for (y in 0 until shot.height step STRIDE) {
            for (x in 0 until shot.width step STRIDE) {
                total++
                if (near(shot.getPixel(x, y), colour)) matching++
            }
        }
        return matching.toDouble() / total
    }

    private fun near(pixel: Int, colour: Int): Boolean =
        listOf(
                Color.red(pixel) to Color.red(colour),
                Color.green(pixel) to Color.green(colour),
                Color.blue(pixel) to Color.blue(colour),
            )
            .all { (actual, wanted) -> if (wanted > 127) actual > 200 else actual < 60 }

    private fun video(
        name: String,
        width: Int,
        height: Int,
        stretches: List<Pair<Int, Long>>,
    ): File {
        val items = stretches.mapIndexed { index, (colour, millis) ->
            val file = File(app.cacheDir, "$name-$index.png")
            val image = createBitmap(width, height)
            image.eraseColor(colour)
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
        val out = File(app.cacheDir, "$name.mp4").apply { delete() }
        val done = CompletableDeferred<ExportException?>()
        InstrumentationRegistry.getInstrumentation().runOnMainSync {
            Transformer.Builder(app)
                .setVideoMimeType(MimeTypes.VIDEO_H264)
                .setEncoderFactory(
                    StudioEncoderFactory(
                        DefaultEncoderFactory.Builder(app)
                            .setRequestedVideoEncoderSettings(
                                VideoEncoderSettings.Builder().setiFrameIntervalSeconds(1f).build()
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

    private companion object {
        const val DURATION = 4.0
        const val CAMERA_OFFSET = 0.04
        const val WAIT_MILLIS = 10_000L
        const val PREVIEW_MILLIS = 5_000L
        const val STRIDE = 4
        const val SCREEN_SHARE = 0.03
        const val CAMERA_SHARE = 0.001
    }
}
