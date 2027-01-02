package so.cap.mobile

import android.Manifest
import android.app.Notification
import android.app.NotificationManager
import android.app.UiModeManager
import android.content.Intent
import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import android.media.AudioAttributes
import android.media.AudioFormat
import android.media.AudioTrack
import android.media.MediaExtractor
import android.media.MediaFormat
import android.media.MediaMetadataRetriever
import android.os.Build
import android.os.SystemClock
import android.system.ErrnoException
import android.system.Os
import android.system.OsConstants
import android.util.Log
import android.view.KeyEvent
import android.view.Surface
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.test.ComposeTimeoutException
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performTouchInput
import androidx.core.graphics.createBitmap
import androidx.core.graphics.get
import androidx.core.view.WindowCompat
import androidx.lifecycle.Lifecycle
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import androidx.test.uiautomator.By
import androidx.test.uiautomator.UiDevice
import androidx.test.uiautomator.Until
import java.io.File
import java.io.RandomAccessFile
import java.util.regex.Pattern
import kotlin.math.PI
import kotlin.math.abs
import kotlin.math.max
import kotlin.math.sin
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.MainScope
import kotlinx.coroutines.cancel
import kotlinx.coroutines.cancelAndJoin
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.job
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeoutOrNull
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Assume.assumeTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import so.cap.kit.AudioPeaks
import so.cap.kit.BackgroundConfiguration
import so.cap.kit.BackgroundSource
import so.cap.kit.CaptionSettings
import so.cap.kit.CaptionStyle
import so.cap.kit.CaptionTrack
import so.cap.kit.DeviceFinish
import so.cap.kit.DeviceFrames
import so.cap.kit.DeviceStyle
import so.cap.kit.EditRange
import so.cap.kit.RecordingCut
import so.cap.kit.Rgb
import so.cap.kit.SocialAspect
import so.cap.kit.SpokenWord
import so.cap.kit.StatusBars
import so.cap.kit.StudioLayout
import so.cap.kit.StudioProject
import so.cap.kit.StudioRecording
import so.cap.kit.StudioSize
import so.cap.kit.StudioTrack
import so.cap.kit.ZoomSegment
import so.cap.kit.reframed
import so.cap.media.TrackFile
import so.cap.mobile.features.studio.ExportQuality
import so.cap.mobile.features.studio.FilmSound
import so.cap.mobile.features.studio.StudioBatch
import so.cap.mobile.features.studio.StudioBatchItem
import so.cap.mobile.features.studio.StudioBatchResult
import so.cap.mobile.features.studio.StudioExportResult
import so.cap.mobile.features.studio.startStudioBatch
import so.cap.mobile.features.studio.startStudioExport
import so.cap.mobile.services.LiveRecordings
import so.cap.mobile.services.RecorderStartActivity
import so.cap.mobile.services.StudioAssembly
import so.cap.mobile.services.StudioRecordingService
import so.cap.mobile.services.StudioRecordingState

@RunWith(AndroidJUnit4::class)
class StudioTest {
    @get:Rule(order = FreshAppState.OUTERMOST) val fresh = FreshAppState()
    @get:Rule val compose = createEmptyComposeRule()

    private val app = ApplicationProvider.getApplicationContext<CapApplication>()
    private val device = UiDevice.getInstance(InstrumentationRegistry.getInstrumentation())
    private val relay =
        FixtureRelay(
            InstrumentationRegistry.getArguments().getString("capFixtureUrl")
                ?: "http://localhost:4310"
        )
    private lateinit var scenario: ActivityScenario<MainActivity>

    @Before
    fun openStudioMode() {
        recordWithoutTheOverlay(app)
        val automation = InstrumentationRegistry.getInstrumentation().uiAutomation
        automation.grantRuntimePermission(app.packageName, Manifest.permission.CAMERA)
        automation.grantRuntimePermission(app.packageName, Manifest.permission.RECORD_AUDIO)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            automation.grantRuntimePermission(
                app.packageName,
                Manifest.permission.POST_NOTIFICATIONS,
            )
        }
        app.services.studioProjects.removeAll()
        launchStudio()
    }

    private fun launchStudio() {
        scenario =
            ActivityScenario.launch(
                Intent(app, MainActivity::class.java)
                    .putExtra(LaunchArguments.API_BASE_URL, relay.origin)
                    .putExtra(
                        LaunchArguments.DEBUG_SESSION,
                        "0f3a5c2e-6b4d-4a7f-9e1c-2d3b4a5c6d7e:user_richie",
                    )
            )
        compose.waitUntil(WAIT_MILLIS) {
            compose
                .onAllNodes(hasContentDescription("Studio Mode"))
                .fetchSemanticsNodes()
                .isNotEmpty()
        }
        compose.onNode(hasContentDescription("Studio Mode")).performClick()
    }

    @After
    fun signOut() {
        DebugRecordingControl.holdEndOfInputStream = false
        DebugRecordingControl.holdCameraEndOfInputStream = false
        StudioRecordingService.stop(app)
        try {
            awaitStudio("stop", SAVE_MILLIS) {
                it is StudioRecordingState.Idle || it is StudioRecordingState.Saved
            }
        } finally {
            app.services.capture.setMode("INSTANT")
            scenario.close()
            relay.close()
            app.services.vault.clear()
            app.services.studioProjects.removeAll()
            // Otherwise the next test's Cap opens the editor of a project that is gone.
            (StudioRecordingService.current.value as? StudioRecordingState.Saved)?.let {
                StudioRecordingService.opened(it.projectId)
            }
        }
    }

    @Test
    fun tappingTheShutterDuringTheStudioCountdownCancelsItBeforeAnyModeChange() {
        compose.onNode(hasContentDescription("Start recording")).performClick()
        acceptCaptureConsent()
        awaitServiceCountdown()
        compose.onNode(hasContentDescription("Cancel")).performClick()
        awaitCountdownCancelled()

        val started = runBlocking {
            withTimeoutOrNull(1_000) {
                StudioRecordingService.current.first { it is StudioRecordingState.Recording }
            }
        }

        assertNull(started)
    }

    @Test
    fun leavingCapDuringTheStudioCountdownStartsStudioRecording() {
        compose.onNode(hasContentDescription("Start recording")).performClick()
        acceptCaptureConsent()
        awaitServiceCountdown()

        scenario.moveToState(Lifecycle.State.CREATED)
        val started = runBlocking {
            withTimeoutOrNull(5_000) {
                StudioRecordingService.current.first { it is StudioRecordingState.Recording }
            }
        }
        scenario.moveToState(Lifecycle.State.RESUMED)

        assertNotNull(started)
    }

    @Test
    fun tappingTheShutterDuringTheStudioCountdownCancelsIt() {
        compose.onNode(hasContentDescription("Start recording")).performClick()
        acceptCaptureConsent()
        awaitServiceCountdown()
        awaitCountdownCancelButton()

        compose.onNode(hasContentDescription("Cancel")).performClick()

        val started = runBlocking {
            withTimeoutOrNull(4_000) {
                StudioRecordingService.current.first { it is StudioRecordingState.Recording }
            }
        }
        assertNull(started)
    }

    @Test
    fun closingTheRecorderDuringTheStudioCountdownCancelsIt() {
        compose.onNode(hasContentDescription("Start recording")).performClick()
        acceptCaptureConsent()
        awaitServiceCountdown()
        awaitCountdownCancelButton()

        // UiDevice waits for a still screen before it presses, and a countdown never is one.
        InstrumentationRegistry.getInstrumentation().sendKeyDownUpSync(KeyEvent.KEYCODE_BACK)
        awaitCountdownCancelled()

        val started = runBlocking {
            withTimeoutOrNull(4_000) {
                StudioRecordingService.current.first { it is StudioRecordingState.Recording }
            }
        }
        assertNull(started)
    }

    @Test
    fun theCameraCannotBeTurnedOffDuringAStudioRecording() {
        compose.onNode(hasContentDescription("Start recording")).performClick()
        acceptCaptureConsent()
        awaitRecording()
        val recording = checkNotNull(app.services.studioProjects.directory("").listFiles()).single()
        awaitRecorded(recording, screen = 1.5, camera = 1.5)

        val cameraControls = compose.onAllNodes(hasTestTag("recorder-camera")).fetchSemanticsNodes()
        assertTrue(cameraControls.none { SemanticsActions.OnClick in it.config })
        compose
            .onNode(hasContentDescription("Camera preview. Tap to turn the camera off"))
            .assertDoesNotExist()
        compose
            .onNode(hasContentDescription("Camera is off. Tap to turn it on"))
            .assertDoesNotExist()

        compose.onNode(hasContentDescription("Stop recording")).performClick()
    }

    @Test
    fun aStudioRecordingCanBeOpenedAgainAfterTheEditorAndTheAppClose() {
        record()
        compose.onNode(hasContentDescription("Close")).performClick()
        continueLastRecording()

        compose.onNode(hasContentDescription("Close")).performClick()
        scenario.close()
        launchStudio()
        continueLastRecording()
    }

    @Test
    fun anExportShowsTheCameraFromItsFirstFrameWhenTheCameraOpenedLate() {
        scenario.close()
        val projects = app.services.studioProjects
        val id = projects.create()
        solidVideo(app, "lag-screen", 360, 640, listOf(Color.MAGENTA to 2_000L))
            .copyTo(projects.screen(id), overwrite = true)
        solidVideo(app, "lag-camera", 360, 360, listOf(Color.GREEN to 2_000L))
            .copyTo(projects.camera(id), overwrite = true)
        val project =
            StudioProject(
                id = id,
                title = "Camera lag",
                createdAt = 0,
                recording =
                    StudioRecording(
                        duration = 2.0,
                        screen = StudioTrack(360, 640),
                        camera = StudioTrack(360, 360),
                        cameraOffset = CAMERA_LAG,
                        cameraDuration = 2.0 - CAMERA_LAG,
                    ),
                background = BackgroundConfiguration(BackgroundSource.Color(Rgb(48, 48, 48))),
            )

        val file = export(project, "camera-lag.mp4")

        val (width, height) =
            StudioLayout.exportSize(
                StudioLayout.baseSize(project),
                ExportQuality.HD.longEdge,
                ExportQuality.HD.shortEdge,
            )
        val camera =
            checkNotNull(
                StudioLayout.frame(project, StudioSize(width.toDouble(), height.toDouble())).camera
            )
        val x = (camera.x + camera.width / 2).toInt()
        val y = (camera.y + camera.height / 2).toInt()
        val retriever = MediaMetadataRetriever()
        retriever.setDataSource(file.path)
        val first = videoSampleTimes(file).first()
        val opening = frame(retriever, first / 1_000_000.0)
        val later = frame(retriever, 1.0)
        retriever.release()
        assertColour(Rgb(0, 255, 0), later.getPixel(x, y))
        assertColour(Rgb(0, 255, 0), opening.getPixel(x, y))
    }

    @Test
    fun aStudioRecordingKeepsSeparateTracksOpensTheEditorAndUploadsItsExport() {
        val project = record()

        val screen = tracks(app.services.studioProjects.screen(project.id))
        assertEquals(listOf("audio", "video"), screen.sorted())
        assertTrue(project.recording.duration >= 1.5)
        assertNotNull(project.recording.camera)
        assertEquals(listOf("video"), tracks(app.services.studioProjects.camera(project.id)))
        assertTrue(abs(project.recording.cameraOffset) < 5.0)
        compose.onNode(hasTestTag("studio-timeline")).assertExists()
        compose.onNode(hasTestTag("studio-export")).performClick()
        compose.onNode(hasTestTag("export-link")).performClick()
        compose.waitUntil(EXPORT_MILLIS) { "POST /api/mobile/uploads" in relay.requests }

        val created = checkNotNull(relay.bodies["POST /api/mobile/uploads"])
        assertTrue(created, "video/mp4" in created)
        assertTrue(app.services.studioProjects.screen(project.id).isFile)
    }

    @Test
    fun aDrainThatNeverAnswersKeepsAPlayablePartialStudioRecording() {
        val projects = app.services.studioProjects
        DebugRecordingControl.holdEndOfInputStream = true
        try {
            compose.onNode(hasContentDescription("Start recording")).performClick()
            acceptCaptureConsent()
            awaitRecording()
            val id = checkNotNull(projects.directory("").listFiles()).single().name
            val started = SystemClock.elapsedRealtimeNanos()
            compose.waitUntil(WAIT_MILLIS) {
                recordedSeconds(projects.screen(id)) >= 1.5
            }

            compose.onNode(hasContentDescription("Stop recording")).performClick()
            val recordedSeconds = (SystemClock.elapsedRealtimeNanos() - started) / 1_000_000_000.0
            compose.waitUntil(SAVE_MILLIS) {
                compose.onAllNodes(hasTestTag("studio-export")).fetchSemanticsNodes().isNotEmpty()
            }

            val project = checkNotNull(projects.load(id))
            val kept = project.recording.duration
            assertTrue(
                "kept $kept after $recordedSeconds",
                abs(kept - recordedSeconds) < RECORDING_SLACK,
            )
            assertTrue(projects.screen(id).isFile)
            assertEquals(emptyList<String>(), projects.unfinished())

            val video = trackDuration(projects.screen(id), "video")
            assertTrue("$video vs $kept", abs(video - kept) < TRACK_SLACK)
            val retriever = MediaMetadataRetriever()
            retriever.setDataSource(projects.screen(id).path)
            assertNotNull(frame(retriever, kept / 2))
            assertNotNull(frame(retriever, (kept - 0.05).coerceAtLeast(0.0)))
            retriever.release()
        } finally {
            DebugRecordingControl.holdEndOfInputStream = false
        }

        compose.waitUntil(WAIT_MILLIS) {
            notificationTexts().any { "so it ends at 0:0" in it }
        }
    }

    @Test
    fun aCameraDrainThatNeverAnswersKeepsTheCameraTrack() {
        val projects = app.services.studioProjects
        DebugRecordingControl.holdCameraEndOfInputStream = true
        try {
            compose.onNode(hasContentDescription("Start recording")).performClick()
            acceptCaptureConsent()
            awaitRecording()
            val id = checkNotNull(projects.directory("").listFiles()).single().name
            compose.waitUntil(WAIT_MILLIS) {
                recordedSeconds(projects.screen(id)) >= 1.5 &&
                    recordedSeconds(projects.camera(id)) >= 1.5
            }

            compose.onNode(hasContentDescription("Stop recording")).performClick()
            compose.waitUntil(SAVE_MILLIS) {
                compose.onAllNodes(hasTestTag("studio-export")).fetchSemanticsNodes().isNotEmpty()
            }

            val project = checkNotNull(projects.load(id))
            assertNotNull(project.recording.camera)
            assertTrue(projects.camera(id).isFile)
            assertEquals(emptyList<String>(), projects.unfinished())
            assertEquals(listOf("video"), tracks(projects.camera(id)))

            val video = trackDuration(projects.camera(id), "video")
            assertTrue(video > 0.0)
            val retriever = MediaMetadataRetriever()
            retriever.setDataSource(projects.camera(id).path)
            assertNotNull(frame(retriever, video / 2))
            retriever.release()
        } finally {
            DebugRecordingControl.holdCameraEndOfInputStream = false
        }

        compose.waitUntil(WAIT_MILLIS) {
            notificationTexts().any { it.matches(KEPT_NOTIFICATION) }
        }
    }

    @Test
    fun anExportDrawsTheBackgroundZoomsAtTheRightMomentAndPutsTheCameraOnTop() {
        val recorded = record()
        scenario.close()
        val duration = recorded.recording.duration
        val stillTail =
            duration - trackDuration(app.services.studioProjects.screen(recorded.id), "video")
        val styled =
            recorded.copy(
                clips =
                    listOf(EditRange(0.0, duration / 2 - 0.4), EditRange(duration / 2, duration)),
                background =
                    BackgroundConfiguration(
                        source = BackgroundSource.Color(Rgb(255, 0, 0)),
                        padding = 30.0,
                        shadow = 0.0,
                    ),
            )
        val first = styled.timeline.clips.first().let { it.end - it.start }
        val output = styled.timeline.outputDuration
        val zoomStart = first + 0.1
        val zoomed =
            styled.copy(
                zoomSegments =
                    listOf(ZoomSegment(zoomStart, output, amount = 3.0, x = 0.5, y = 0.5))
            )
        val withCamera = export(zoomed, "with-camera.mp4")
        val withoutCamera =
            export(zoomed.copy(camera = zoomed.camera.copy(hide = true)), "without-camera.mp4")

        val (width, height) =
            StudioLayout.exportSize(
                StudioLayout.baseSize(zoomed),
                ExportQuality.HD.longEdge,
                ExportQuality.HD.shortEdge,
            )
        val retriever = MediaMetadataRetriever()
        retriever.setDataSource(withCamera.path)
        assertEquals(width.toString(), retriever.extractMetadata(METADATA_WIDTH))
        assertEquals(height.toString(), retriever.extractMetadata(METADATA_HEIGHT))
        val audio = trackDuration(withCamera, "audio")
        assertTrue("$audio vs $output", abs(audio - output) < AUDIO_SLACK)
        val video = trackDuration(withCamera, "video")
        assertTrue("$video vs $output", video >= output - max(0.0, stillTail) - AUDIO_SLACK)
        val before = frame(retriever, first / 2)
        val during = frame(retriever, zoomStart + StudioLayout.ZOOM_RAMP + 0.2)
        retriever.release()
        assertTrue(isRed(before.getPixel(4, 4)))
        assertTrue(!isRed(during.getPixel(4, 4)))
        run {
            val size = StudioSize(width.toDouble(), height.toDouble())
            val camera = checkNotNull(StudioLayout.frame(zoomed, size).camera)
            val x = (camera.x + camera.width / 2).toInt()
            val y = (camera.y + camera.height / 2).toInt()
            val hidden = MediaMetadataRetriever()
            hidden.setDataSource(withoutCamera.path)
            val shown = MediaMetadataRetriever()
            shown.setDataSource(withCamera.path)
            assertNotEquals(
                frame(hidden, first / 2).getPixel(x, y),
                frame(shown, first / 2).getPixel(x, y),
            )
            hidden.release()
            shown.release()
        }
    }

    @Test
    fun theDefaultSkyBackgroundIsExported() {
        val recorded = record()
        scenario.close()

        val output = export(recorded, "default-background.mp4", motionBlur = false)

        val retriever = MediaMetadataRetriever()
        retriever.setDataSource(output.path)
        val frame = frame(retriever, 0.5)
        retriever.release()
        assertColour(Rgb(0x00, 0x90, 0xFF), frame.getPixel(frame.width / 2, 4))
        assertColour(
            Rgb(0xC5, 0xEA, 0xFF),
            frame.getPixel(frame.width / 2, frame.height - 5),
        )
        val row = (frame.height * 0.18).toInt()
        val reds =
            ((frame.width * 0.72).toInt() until frame.width).map {
                frame.getPixel(it, row) shr 16 and 0xFF
            }
        assertTrue(
            "The exported upper cloud was not soft enough: ${reds.min()}..${reds.max()}",
            reds.max() - reds.min() > 30,
        )
    }

    @Test
    fun anExportBurnsInCaptionsOnlyWhileTheyAreSpoken() {
        val recorded = record()
        scenario.close()
        val output = recorded.timeline.outputDuration
        val spoken = output / 2
        val words =
            listOf(
                SpokenWord("Hello", spoken - 0.6, spoken - 0.2, 0.9),
                SpokenWord("from", spoken - 0.2, spoken + 0.2, 0.9),
                SpokenWord("Cap", spoken + 0.2, spoken + 0.6, 0.9),
            )
        val captioned =
            recorded.copy(
                camera = recorded.camera.copy(hide = true),
                captions = CaptionSettings(enabled = true, style = CaptionStyle.CLEAN),
            )
        val plain = export(captioned, "plain.mp4")
        val burned =
            export(captioned, "captioned.mp4", captions = CaptionTrack(words, captioned.timeline))

        val withCaptions = MediaMetadataRetriever().apply { setDataSource(burned.path) }
        val without = MediaMetadataRetriever().apply { setDataSource(plain.path) }
        val during = changedInCaptionBand(frame(without, spoken), frame(withCaptions, spoken))
        val quiet = changedInCaptionBand(frame(without, 0.1), frame(withCaptions, 0.1))
        withCaptions.release()
        without.release()

        assertTrue("$during", during > 0.05)
        assertTrue("$quiet", quiet < 0.02)
    }

    private fun interiorHoldsProject(): StudioProject {
        scenario.close()
        val projects = app.services.studioProjects
        val id = projects.create()
        val assets = InstrumentationRegistry.getInstrumentation().context.assets
        assets.open("studio/interior-holds.mp4").use { input ->
            projects.screen(id).outputStream().use { input.copyTo(it) }
        }
        return StudioProject(
            id = id,
            title = "Interior holds",
            createdAt = 0,
            recording = StudioRecording(3.0, StudioTrack(192, 320), microphone = true),
            clips = listOf(EditRange(0.0, 3.0)),
            background = BackgroundConfiguration(BackgroundSource.Color(Rgb(30, 30, 30))),
            captions = CaptionSettings(enabled = true, style = CaptionStyle.CLEAN),
        )
    }

    @Test
    fun aPlainExportPreservesInteriorHoldsAndEverySourceFrame() {
        val project = interiorHoldsProject()
        val expected = (0..6).toList() + listOf(30, 60) + (69..89)

        fun verify(file: File) {
            val times = videoSampleTimes(file)
            assertEquals("${file.name}: $times", expected.size, times.size)
            assertEquals(3.0, trackDuration(file, "video"), 0.0001)
            assertEquals(3.0, trackDuration(file, "audio"), 1024.0 / 48000)
            MediaMetadataRetriever().use { reader ->
                reader.setDataSource(file.path)
                val frames = reader.getFramesAtIndex(0, times.size)
                assertEquals(expected.size, frames.size)
                for ((index, id) in expected.withIndex()) {
                    val frame = frames[index]
                    val tag = "${file.name} at ${times[index]} us"
                    assertTrue(tag, abs(times[index] * 30 - id * 1_000_000L) <= 12L * 30)
                    var decoded = 0
                    for (bit in 0..6) {
                        val x = frame.width / 2 + (bit - 3) * 20
                        val upper = Color.red(frame.getPixel(x, frame.height / 2 - 12))
                        val lower = Color.red(frame.getPixel(x, frame.height / 2 + 12))
                        assertTrue(tag, abs(upper - lower) > 120)
                        if (upper > lower) decoded = decoded or (1 shl bit)
                    }
                    assertEquals(tag, id, decoded)
                }
            }
        }

        verify(app.services.studioProjects.screen(project.id))
        verify(export(project, "interior-plain.mp4"))
    }

    @Test
    fun captionsAdvanceAndClearInsideScreenHolds() {
        val project = interiorHoldsProject()
        val track =
            CaptionTrack(
                listOf(
                    SpokenWord("Cap", 0.25, 0.75, 1.0),
                    SpokenWord("Cap", 0.75, 1.25, 1.0),
                    SpokenWord("Cap", 1.25, 1.75, 1.0),
                ),
                project.timeline,
            )
        val file = export(project, "interior-captions.mp4", captions = track)
        val times = videoSampleTimes(file)
        assertEquals(3.0, trackDuration(file, "video"), 0.0001)
        assertEquals(3.0, trackDuration(file, "audio"), 1024.0 / 48000)
        MediaMetadataRetriever().use { reader ->
            reader.setDataSource(file.path)
            fun litPixelsAt(timeUs: Long): Int {
                val index = times.indexOfLast { it <= timeUs }
                val frame = checkNotNull(reader.getFrameAtIndex(index))
                var count = 0
                for (y in frame.height * 78 / 100 until frame.height * 90 / 100) {
                    for (x in frame.width / 4 until frame.width * 3 / 4) {
                        val rgb = frame.getPixel(x, y)
                        if (minOf(Color.red(rgb), Color.green(rgb), Color.blue(rgb)) > 210) count++
                    }
                }
                return count
            }

            val counts =
                listOf(200_000L, 300_000L, 800_000L, 1_300_000L, 2_100_000L, 2_200_000L)
                    .map(::litPixelsAt)
            val sample = "White pixels $counts at presentation times $times"
            assertEquals(sample, 0, counts[0])
            assertTrue(sample, counts[1] > 0)
            assertTrue(sample, counts[2] > counts[1] * 1.5)
            assertTrue(sample, counts[3] > counts[2] * 1.25)
            assertTrue(sample, counts[4] > 0)
            assertEquals(sample, 0, counts[5])
        }
    }

    @Test
    fun editedHeldScreenReleasesAcrossTheCutWithAndWithoutCamera() {
        val project =
            interiorHoldsProject().copy(clips = listOf(EditRange(0.0, 1.0), EditRange(2.0, 3.0)))
        val camera = app.services.studioProjects.camera(project.id)
        solidVideo(app, "cadence-camera", 192, 192, listOf(Color.GREEN to 3_000L)).copyTo(camera)
        val track =
            CaptionTrack(
                listOf(
                    SpokenWord("Cap", 0.25, 0.75, 1.0),
                    SpokenWord("Cap", 0.75, 1.0, 1.0),
                    SpokenWord("Cap", 2.10, 2.35, 1.0),
                ),
                project.timeline,
            )
        val withCamera =
            project.copy(
                recording =
                    project.recording.copy(camera = StudioTrack(192, 192), cameraDuration = 3.0)
            )
        for ((name, edit) in listOf("cut" to project, "camera" to withCamera)) {
            val plain = export(edit, "$name-plain.mp4")
            val burned = export(edit, "$name-captions.mp4", captions = track)
            val original = videoSampleTimes(plain)
            val extra = listOf(250_000L, 750_000L, 1_100_000L, 1_750_000L)
            val expected = (original + extra).distinct().sorted()
            val actual = videoSampleTimes(burned)
            assertEquals("$name $actual", expected.size, actual.size)
            expected.zip(actual).forEach { (at, observed) ->
                assertTrue("$name $at vs $observed", abs(at - observed) <= 12L)
            }
            assertEquals(2.0, trackDuration(plain, "video"), 0.0001)
            assertEquals(2.0, trackDuration(burned, "video"), 0.0001)
            assertEquals(trackDuration(plain, "audio"), trackDuration(burned, "audio"), 0.025)
            assertFalse(app.cacheDir.walk().any { it.name.endsWith(".part") })
        }
    }

    @Test
    fun clipsInAnotherOrderExportInThatOrderWithTheirSoundAndCamera() {
        val project = interiorHoldsProject()
        val camera = app.services.studioProjects.camera(project.id)
        val seconds = listOf(Color.RED, Color.GREEN, Color.BLUE)
        solidVideo(app, "order-camera", 192, 192, seconds.zip(listOf(900L, 1_000L, 1_100L)))
            .copyTo(camera)
        val moved =
            project.copy(
                recording =
                    project.recording.copy(camera = StudioTrack(192, 192), cameraDuration = 3.0),
                clips = listOf(EditRange(1.0, 2.0), EditRange(0.0, 1.0), EditRange(2.0, 3.0)),
            )

        val file = export(moved, "order.mp4")

        assertEquals(3.0, trackDuration(file, "video"), 0.0001)
        assertEquals(3.0, trackDuration(file, "audio"), AUDIO_SLACK)
        val retriever = MediaMetadataRetriever()
        retriever.setDataSource(file.path)
        val pictures = listOf(0.25, 1.25, 2.5).map { frame(retriever, it) }
        retriever.release()
        val size = StudioSize(pictures[0].width.toDouble(), pictures[0].height.toDouble())
        val inset = checkNotNull(StudioLayout.frame(moved, size).camera)
        val x = (inset.x + inset.width / 2).toInt()
        val y = (inset.y + inset.height / 2).toInt()
        pictures.zip(listOf(Color.GREEN, Color.RED, Color.BLUE)).forEach { (picture, colour) ->
            assertColour(
                Rgb(Color.red(colour), Color.green(colour), Color.blue(colour)),
                picture.getPixel(x, y),
            )
        }
    }

    @Test
    fun anExportWithAPhoneFrameDrawsTheBezelTheCameraHoleAndEachStretchsOwnCleanBar() {
        val recorded = record()
        scenario.close()
        val captured = recorded.recording.insets.first()
        assertEquals(0.0, captured.start, 0.0)
        assertTrue(captured.insets.statusBar > 0)
        assertNotNull(captured.barColor)
        val green = Rgb(0, 255, 0)
        val blue = Rgb(0, 0, 255)
        val framed =
            recorded.copy(
                recording =
                    recorded.recording.copy(
                        insets =
                            listOf(
                                captured.copy(barColor = green),
                                captured.copy(start = SECOND_STRETCH, barColor = blue),
                            )
                    ),
                background =
                    BackgroundConfiguration(
                        source = BackgroundSource.Color(Rgb(255, 0, 0)),
                        padding = 20.0,
                        shadow = 0.0,
                        device =
                            DeviceStyle(
                                frame = true,
                                finish = DeviceFinish.DARK,
                                punchHole = true,
                                cleanStatusBar = true,
                            ),
                    ),
                camera = recorded.camera.copy(hide = true),
            )

        val file = export(framed, "framed.mp4")

        val (width, height) =
            StudioLayout.exportSize(
                StudioLayout.baseSize(framed),
                ExportQuality.HD.longEdge,
                ExportQuality.HD.shortEdge,
            )
        val layout = StudioLayout.frame(framed, StudioSize(width.toDouble(), height.toDouble()))
        val body = checkNotNull(layout.device).body
        val screen = layout.display
        val retriever = MediaMetadataRetriever()
        retriever.setDataSource(file.path)
        val first = frame(retriever, 0.5)
        val second = frame(retriever, SECOND_STRETCH + 1.0)
        retriever.release()
        val middle = (screen.y + screen.height / 2).toInt()
        val bezel = first.getPixel(((body.x + screen.x) / 2).toInt(), middle)
        assertTrue(
            Integer.toHexString(bezel),
            listOf(bezel shr 16, bezel shr 8, bezel).all { (it and 0xFF) < 70 },
        )
        assertTrue(isRed(first.getPixel((body.x - 6).toInt(), middle)))
        val track = framed.recording.screen
        val statusBar =
            checkNotNull(StatusBars.geometry(captured.insets, track))
                .placed(screen.width / track.width, screen.x, screen.y)
        val bar = StatusBars.layout(statusBar)
        val hole = DeviceFrames.punchHole(screen, statusBar)
        val time = checkNotNull(bar.time)
        val gapX = ((time.right + hole.x - hole.radius) / 2).toInt()
        val gapY = (bar.bar.y + bar.bar.height / 2).toInt()
        assertTrue(time.right < hole.x - hole.radius)
        assertColour(green, first.getPixel(gapX, gapY))
        assertColour(blue, second.getPixel(gapX, gapY))
        assertColour(Rgb(0, 0, 0), first.getPixel(hole.x.toInt(), hole.y.toInt()))
    }

    @Test
    fun turningThePhoneMidRecordingStartsAStretchWithItsOwnInsets() {
        val project = record(turn = true)
        val spans = project.recording.insets
        spans.forEach { Log.i("CapRotation", it.toString()) }
        assertTrue(spans.toString(), spans.size >= 3)
        val upright = spans.first()
        val turned = spans.first { it.insets.width > it.insets.height }
        assertTrue(spans.toString(), spans.last().insets.height > spans.last().insets.width)
        assertTrue(upright.toString(), upright.insets.height > upright.insets.width)
        assertTrue(turned.toString(), turned.insets.width > turned.insets.height)
        assertTrue(turned.toString(), turned.start > 0 && turned.start < project.recording.duration)
        assertTrue(upright.insets.statusBar > 0)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            assertTrue(turned.toString(), turned.insets.statusBar > 0)
            assertNotNull(turned.barColor)
        } else {
            assertEquals(0, turned.insets.statusBar)
        }
    }

    @Test
    fun allThreeAspectsExportInTurnEachWithItsOwnLayout() {
        val recorded = record()
        scenario.close()
        val styled =
            recorded.copy(
                background =
                    BackgroundConfiguration(
                        source = BackgroundSource.Color(Rgb(255, 0, 0)),
                        padding = 10.0,
                        shadow = 0.0,
                    )
            )
        val projects = app.services.studioProjects
        val single = File(app.cacheDir, "single.mp4")
        val singleStarted = SystemClock.elapsedRealtime()
        export(styled.reframed(SocialAspect.WIDE), single.name)
        val singleMillis = SystemClock.elapsedRealtime() - singleStarted
        val items = SocialAspect.entries.map { StudioBatchItem(it, projects.export(styled, it)) }
        val seen = mutableListOf<Int>()
        val result = CompletableDeferred<StudioBatchResult>()
        val scope = MainScope()
        val started = SystemClock.elapsedRealtime()
        InstrumentationRegistry.getInstrumentation().runOnMainSync {
            startStudioBatch(
                app,
                styled,
                projects.screen(styled.id),
                projects.camera(styled.id),
                ExportQuality.HD,
                motionBlur = true,
                null,
                items,
                scope,
                onProgress = { index, _ -> if (seen.lastOrNull() != index) seen += index },
                onFinished = { result.complete(it) },
            )
        }
        val finished = runBlocking { result.await() }
        val batchMillis = SystemClock.elapsedRealtime() - started
        scope.cancel()
        Log.i("CapReframe", "single 16:9 export ${singleMillis}ms, all three ${batchMillis}ms")

        assertEquals(StudioBatchResult.Done(items.map { it.out }), finished)
        assertEquals(listOf(0, 1, 2), seen)
        assertEquals(
            listOf("9x16.mp4", "1x1.mp4", "16x9.mp4"),
            items.map { it.out.name.substringAfterLast(' ') },
        )
        for (item in items) {
            val project = styled.reframed(item.aspect)
            val (width, height) =
                StudioLayout.exportSize(
                    StudioLayout.baseSize(project),
                    ExportQuality.HD.longEdge,
                    ExportQuality.HD.shortEdge,
                )
            val layout =
                StudioLayout.frame(project, StudioSize(width.toDouble(), height.toDouble()))
            val retriever = MediaMetadataRetriever()
            retriever.setDataSource(item.out.path)
            val image = frame(retriever, 0.5)
            retriever.release()
            assertEquals(item.aspect.toString(), width to height, image.width to image.height)
            val screen = layout.display
            val middle = (screen.y + screen.height / 2).toInt()
            assertTrue(
                item.aspect.toString(),
                isRed(image.getPixel((screen.x / 2).toInt(), middle)),
            )
            assertFalse(
                item.aspect.toString(),
                isRed(image.getPixel((screen.x + screen.width / 2).toInt(), middle)),
            )
            val camera = checkNotNull(layout.camera)
            val cameraOnly = maxOf(camera.x, screen.right)
            assertTrue(item.aspect.toString(), camera.right - cameraOnly > CAMERA_ONLY_MIN)
            assertFalse(
                item.aspect.toString(),
                isRed(
                    image.getPixel(
                        ((cameraOnly + camera.right) / 2).toInt(),
                        (camera.y + camera.height / 2).toInt(),
                    )
                ),
            )
        }
        val wide = StudioLayout.frame(styled.reframed(SocialAspect.WIDE), StudioSize(1280.0, 720.0))
        assertTrue(checkNotNull(wide.camera).x > wide.display.right)
    }

    @Test
    fun cancellingABatchPartWayLeavesNoFilesBehind() {
        val recorded = record()
        scenario.close()
        val projects = app.services.studioProjects
        val items = SocialAspect.entries.map { StudioBatchItem(it, projects.export(recorded, it)) }
        val second = CompletableDeferred<Unit>()
        val scope = MainScope()
        lateinit var batch: StudioBatch
        InstrumentationRegistry.getInstrumentation().runOnMainSync {
            batch =
                startStudioBatch(
                    app,
                    recorded,
                    projects.screen(recorded.id),
                    projects.camera(recorded.id),
                    ExportQuality.HD,
                    motionBlur = true,
                    null,
                    items,
                    scope,
                    onProgress = { index, _ -> if (index == 1) second.complete(Unit) },
                    onFinished = {
                        second.completeExceptionally(
                            AssertionError("The batch finished before its second export: $it")
                        )
                    },
                )
        }
        runBlocking { second.await() }
        assertTrue(items[0].out.isFile)
        InstrumentationRegistry.getInstrumentation().runOnMainSync { batch.cancel() }
        scope.cancel()

        items.forEach { assertFalse(it.out.name, it.out.exists()) }
        assertTrue(projects.screen(recorded.id).isFile)
    }

    @Test
    fun aBatchWhoseScreenHasGoneStopsAndLeavesNoFilesBehind() {
        val recorded = record()
        scenario.close()
        val projects = app.services.studioProjects
        val items = SocialAspect.entries.map { StudioBatchItem(it, projects.export(recorded, it)) }
        val second = CompletableDeferred<Unit>()
        val finished = CompletableDeferred<StudioBatchResult>()
        val scope = MainScope()
        InstrumentationRegistry.getInstrumentation().runOnMainSync {
            startStudioBatch(
                app,
                recorded,
                projects.screen(recorded.id),
                projects.camera(recorded.id),
                ExportQuality.HD,
                motionBlur = true,
                null,
                items,
                scope,
                onProgress = { index, _ -> if (index == 1) second.complete(Unit) },
                onFinished = {
                    second.completeExceptionally(
                        AssertionError("The batch finished before its second export: $it")
                    )
                    finished.complete(it)
                },
            )
        }
        runBlocking {
            second.await()
            scope.coroutineContext.job.cancelAndJoin()
        }

        items.forEach { assertFalse(it.out.name, it.out.exists()) }
        assertFalse(finished.isCompleted)
        assertTrue(projects.screen(recorded.id).isFile)
    }

    @Test
    fun aRecordingCutOffAfterATurnKeepsTheTurnedStretch() {
        var cutOff: StudioProject? = null
        val project = record(turn = true) { id -> cutOff = app.services.studioProjects.draft(id) }
        val recovered = checkNotNull(cutOff).recording.insets.map { it.copy(barColor = null) }
        val saved = project.recording.insets.map { it.copy(barColor = null) }
        assertTrue(recovered.toString(), recovered.any { it.insets.width > it.insets.height })
        assertEquals(saved.take(recovered.size), recovered)
    }

    @Test
    fun anUnfinishedExportIsRemovedWithTheProjects() {
        val project = record()
        scenario.close()
        val projects = app.services.studioProjects
        val scope = MainScope()
        val out = projects.export(project)
        InstrumentationRegistry.getInstrumentation().runOnMainSync {
            val export =
                startStudioExport(
                    app,
                    project,
                    projects.screen(project.id),
                    projects.camera(project.id),
                    quality = ExportQuality.HD,
                    motionBlur = false,
                    captions = null,
                    out = out,
                    scope = scope,
                    onProgress = {},
                    onFinished = {},
                )
            projects.removeAll()
            export.cancel()
        }
        scope.cancel()

        assertFalse(checkNotNull(out.parentFile).exists())
    }

    @Test
    fun aFailedExportSaysSoAndKeepsTheRecording() {
        val recorded = record()
        scenario.close()
        val missing = File(app.cacheDir, "missing.mp4")
        val result = CompletableDeferred<StudioExportResult>()
        val scope = MainScope()
        InstrumentationRegistry.getInstrumentation().runOnMainSync {
            startStudioExport(
                app,
                recorded,
                missing,
                null,
                ExportQuality.HD,
                motionBlur = true,
                null,
                File(app.cacheDir, "failed.mp4"),
                scope,
                onProgress = {},
                onFinished = { result.complete(it) },
            )
        }

        val finished = runBlocking { result.await() }
        scope.cancel()

        assertTrue(finished is StudioExportResult.Failed)
        assertTrue(app.services.studioProjects.screen(recorded.id).isFile)
        assertNotNull(app.services.studioProjects.load(recorded.id))
    }

    @Test
    fun aScreenThatCanNoLongerBeWrittenIsSavedUpToThere() {
        saveAfterWriteFailure(camera = false)
    }

    @Test
    fun aCameraThatCanNoLongerBeWrittenIsSavedUpToThere() {
        saveAfterWriteFailure(camera = true)
    }

    private fun saveAfterWriteFailure(camera: Boolean) {
        val projects = app.services.studioProjects
        compose.onNode(hasContentDescription("Start recording")).performClick()
        acceptCaptureConsent()
        awaitRecording()
        val recording = checkNotNull(projects.directory("").listFiles()).single()
        val id = recording.name
        awaitRecorded(recording, screen = 1.5, camera = 1.5)
        breakWrites(if (camera) projects.camera(id) else projects.screen(id))
        if (camera) {
            val before = recordedSeconds(projects.screen(id))
            compose.waitUntil(WAIT_MILLIS) { recordedSeconds(projects.screen(id)) > before + 1 }
            compose.onNode(hasContentDescription("Stop recording")).performClick()
        }
        compose.waitUntil(SAVE_MILLIS) {
            compose.onAllNodes(hasTestTag("studio-export")).fetchSemanticsNodes().isNotEmpty()
        }

        val saved = checkNotNull(projects.load(id))
        val duration = saved.recording.duration
        assertTrue(duration >= StudioAssembly.MIN_DURATION)
        assertEquals(listOf(EditRange(0.0, duration)), saved.clips)
        assertEquals(duration, trackDuration(projects.screen(id), "video"), TRACK_SLACK)
        val track = if (camera) projects.camera(id) else projects.screen(id)
        val kept = if (camera) checkNotNull(saved.recording.cameraDuration) else duration
        assertTrue(kept > 0.0)
        if (camera) assertTrue("camera $kept, screen $duration", kept < duration)
        val retriever = MediaMetadataRetriever()
        try {
            retriever.setDataSource(track.path)
            frame(retriever, kept / 2).recycle()
        } finally {
            retriever.release()
        }
        assertNull(projects.draft(id))
        assertEquals(emptyList<String>(), projects.unfinished())
    }

    @Test
    fun aRecordingThatCannotBeSavedKeepsItsTracksUntilCapCanFinishIt() {
        val projects = app.services.studioProjects
        compose.onNode(hasContentDescription("Start recording")).performClick()
        acceptCaptureConsent()
        awaitRecording()
        val id = checkNotNull(projects.directory("").listFiles()).single().name
        compose.waitUntil(WAIT_MILLIS) { recordedSeconds(projects.screen(id)) >= 1.5 }
        val blocker = File(projects.directory(id), "project.json.next")
        assertTrue(blocker.mkdirs())

        compose.onNode(hasContentDescription("Stop recording")).performClick()
        awaitStudio("give up saving", SAVE_MILLIS) { it == StudioRecordingState.Idle }

        assertNull(StudioRecordingService.ahead.value)
        assertNull(projects.load(id))
        assertTrue(TrackFile.hasVideo(projects.screen(id)))
        assertEquals(listOf(id), projects.unfinished())

        scenario.moveToState(Lifecycle.State.CREATED)
        blocker.delete()
        scenario.moveToState(Lifecycle.State.RESUMED)
        compose.waitUntil(SAVE_MILLIS) {
            compose.onAllNodes(hasTestTag("studio-export")).fetchSemanticsNodes().isNotEmpty()
        }

        val saved = checkNotNull(projects.load(id))
        assertEquals(
            saved.recording.duration,
            trackDuration(projects.screen(id), "video"),
            TRACK_SLACK,
        )
        assertEquals(emptyList<String>(), projects.unfinished())
    }

    @Test
    fun aRecordingCutOffBeforeItIsSavedIsRecoveredNextTime() {
        val projects = app.services.studioProjects
        compose.onNode(hasContentDescription("Start recording")).performClick()
        acceptCaptureConsent()
        awaitRecording()
        val recording = checkNotNull(projects.directory("").listFiles()).single()
        val id = recording.name
        awaitRecorded(recording, screen = 3.5, camera = 3.5)

        assertEquals(listOf(id), projects.unfinished())
        assertNull(StudioAssembly.finishUnfinished(projects))
        assertNull(projects.load(id))

        val cutOff = projects.create()
        projects.screen(id).copyTo(projects.screen(cutOff))
        projects.camera(id).copyTo(projects.camera(cutOff))
        listOf(projects.screen(cutOff), projects.camera(cutOff)).forEach { track ->
            RandomAccessFile(track, "rw").use { it.setLength(it.length() - 9) }
        }
        projects.saveDraft(checkNotNull(projects.draft(id)).copy(id = cutOff))
        compose.onNode(hasContentDescription("Stop recording")).performClick()
        compose.waitUntil(SAVE_MILLIS) {
            compose.onAllNodes(hasTestTag("studio-export")).fetchSemanticsNodes().isNotEmpty()
        }

        val recovered = checkNotNull(StudioAssembly.finishUnfinished(projects))
        assertEquals(cutOff, recovered.id)
        assertEquals(RecordingCut.CAP_CLOSED, recovered.recording.cut)
        val kept = recovered.recording.duration
        val video = trackDuration(projects.screen(cutOff), "video")
        assertTrue("$video vs $kept", kept >= 1.5 && abs(video - kept) < TRACK_SLACK)
        assertEquals(listOf(EditRange(0.0, kept)), recovered.clips)
        assertNotNull(recovered.recording.camera)
        assertTrue(checkNotNull(recovered.recording.cameraDuration) > 0.0)
        val saved = checkNotNull(projects.load(id)).recording
        assertNull(saved.cut)
        assertEquals(saved.cameraOffset, recovered.recording.cameraOffset, 1e-6)
        assertEquals(saved.insets.size, recovered.recording.insets.size)
        assertEquals(emptyList<String>(), projects.unfinished())
    }

    @Test
    fun aStudioProjectThatIsGoneSaysSoAndClosesInsteadOfLoadingForever() {
        StudioRecordingService.finished("missing")

        val missing = hasText("Project unavailable on this device")
        compose.waitUntil(WAIT_MILLIS) {
            compose.onAllNodes(missing).fetchSemanticsNodes().isNotEmpty()
        }
        compose.onNode(hasText("Close")).performClick()

        compose.waitUntil(WAIT_MILLIS) {
            compose
                .onAllNodes(hasContentDescription("Start recording"))
                .fetchSemanticsNodes()
                .isNotEmpty()
        }
    }

    @Test
    fun draggingTheTimelineOfANewRecordingMovesThePictureBeforeAnythingPlays() {
        record(beforeStop = { showBlue(app.services.studioProjects.screen(it)) })
        assertTrue("${blueShare()}", blueShare() < BLUE_SHARE)
        val timeline = compose.onNode(hasTestTag("studio-timeline"))

        timeline.performTouchInput { down(center) }
        compose.waitUntil(WAIT_MILLIS) {
            timeline.performTouchInput { moveBy(Offset(-DRAG_STEP, 0f)) }
            blueShare() > BLUE_SHARE
        }

        timeline.performTouchInput {
            advanceEventTime(500)
            up()
        }
        compose.waitUntil(WAIT_MILLIS) { blueShare() > BLUE_SHARE }
    }

    private fun showBlue(screen: File) {
        val tests = InstrumentationRegistry.getInstrumentation().context
        app.startActivity(
            Intent()
                .setClassName(tests.packageName, BlueActivity::class.java.name)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        )
        compose.waitUntil(WAIT_MILLIS) { blueShare() > 0.5 }
        val from = recordedSeconds(screen)
        compose.waitUntil(SAVE_MILLIS) { recordedSeconds(screen) >= from + 3 }
        device.pressBack()
        compose.waitUntil(WAIT_MILLIS) { blueShare() < BLUE_SHARE }
    }

    private fun blueShare(): Double {
        val shot =
            InstrumentationRegistry.getInstrumentation().uiAutomation.takeScreenshot() ?: return 0.0
        var blue = 0
        var all = 0
        for (y in 0 until shot.height step 16) for (x in 0 until shot.width step 16) {
            val colour = shot[x, y]
            all++
            if (Color.blue(colour) > 200 && Color.red(colour) < 60 && Color.green(colour) < 60)
                blue++
        }
        shot.recycle()
        return blue.toDouble() / all
    }

    @Test
    fun aNewRecordingIsAnalysedForZoomsWhenTheEditorOpens() {
        record()
        awaitZoomAnalysis()
    }

    @Test
    fun anAnalysisCutShortRunsAgainWhenTheRecordingIsOpenedLater() {
        val project = record()
        compose.onNode(hasContentDescription("Close")).performClick()
        app.services.studioProjects.saveLater(
            project.copy(zoomSegments = emptyList(), zoomsSuggested = false)
        ) {}

        continueLastRecording()

        awaitZoomAnalysis()
    }

    @Test
    fun aRecordingStartedStraightAwayOpensOnTheAppBehindTheQuestionAndHasItsSound() {
        app.services.settings.run {
            setRecordingCountdownSeconds(0)
            setRecordingMicrophoneOn(false)
            setRecordingCameraOn(false)
        }
        runBlocking {
            app.services.settings.recordingDefaults.first {
                it.countdownSeconds == 0 && !it.microphoneOn && !it.cameraOn
            }
        }
        val tests = InstrumentationRegistry.getInstrumentation().context
        app.startActivity(
            Intent()
                .setClassName(tests.packageName, PlainPageActivity::class.java.name)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        )
        assertNotNull(device.wait(Until.findObject(By.desc(PLAIN_PAGE)), WAIT_MILLIS))
        val saved =
            Tone().use {
                app.startActivity(
                    Intent(app, RecorderStartActivity::class.java)
                        .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                )
                acceptCaptureConsent()
                awaitRecording()
                val recording =
                    checkNotNull(app.services.studioProjects.directory("").listFiles()).single()
                val screen = app.services.studioProjects.screen(recording.name)
                compose.waitUntil(SAVE_MILLIS) { recordedSeconds(screen) >= 2 }
                assertTrue(checkNotNull(LiveRecordings.current.value).appSound)
                StudioRecordingService.stop(app)
                awaitStudio("save", SAVE_MILLIS) { it is StudioRecordingState.Saved }
                app.services.studioProjects.all().single()
            }

        val screen = app.services.studioProjects.screen(saved.id)
        val retriever = MediaMetadataRetriever().apply { setDataSource(screen.path) }
        val first = frame(retriever, 0.0)
        retriever.release()
        val page =
            Rgb(
                Color.red(PLAIN_PAGE_COLOUR),
                Color.green(PLAIN_PAGE_COLOUR),
                Color.blue(PLAIN_PAGE_COLOUR),
            )
        for (down in 3..17) {
            for (across in 1..9) {
                assertColour(
                    page,
                    first.getPixel(first.width * across / 10, first.height * down / 20),
                )
            }
        }
        val levels = app.services.studioProjects.sound(saved.id)
        val reading = MainScope()
        FilmSound(screen, levels, reading)
        compose.waitUntil(WAIT_MILLIS) { levels.isFile }
        reading.cancel()
        val sound = AudioPeaks(levels.readBytes())
        assertTrue("${sound.peak(0.5, 1.5)}", sound.peak(0.5, 1.5) > 0.3f)
    }

    private class Tone : AutoCloseable {
        private val track =
            AudioTrack.Builder()
                .setAudioAttributes(
                    AudioAttributes.Builder().setUsage(AudioAttributes.USAGE_MEDIA).build()
                )
                .setAudioFormat(
                    AudioFormat.Builder()
                        .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
                        .setSampleRate(RATE)
                        .setChannelMask(AudioFormat.CHANNEL_OUT_MONO)
                        .build()
                )
                .setTransferMode(AudioTrack.MODE_STATIC)
                .setBufferSizeInBytes(RATE * Short.SIZE_BYTES)
                .build()
                .apply {
                    val second =
                        ShortArray(RATE) {
                            (sin(2 * PI * PITCH * it / RATE) * Short.MAX_VALUE / 2)
                                .toInt()
                                .toShort()
                        }
                    write(second, 0, second.size)
                    setLoopPoints(0, second.size, -1)
                    play()
                }

        override fun close() = track.release()

        private companion object {
            const val RATE = 48_000
            const val PITCH = 440.0
        }
    }

    private fun awaitZoomAnalysis() {
        compose.onNode(hasTestTag("studio-tool-zoom")).performClick()
        val suggested = hasTestTag("studio-zoom-card")
        val none = hasText(app.getString(R.string.zoom_none_found))
        val failed = app.getString(R.string.zoom_analysis_failed)
        compose.waitUntil(SAVE_MILLIS) {
            listOf(suggested, none, hasText(failed)).any { matcher ->
                compose.onAllNodes(matcher).fetchSemanticsNodes().isNotEmpty()
            }
        }
        assertTrue(compose.onAllNodes(hasText(failed)).fetchSemanticsNodes().isEmpty())
    }

    @Test
    fun theEditorKeepsLightStatusBarIconsWhenThePhoneIsInLightMode() {
        assumeTrue(Build.VERSION.SDK_INT >= Build.VERSION_CODES.S)
        val modes = app.getSystemService(UiModeManager::class.java)
        modes.setApplicationNightMode(UiModeManager.MODE_NIGHT_NO)
        try {
            scenario.recreate()
            record()
            compose.waitForIdle()
            scenario.onActivity { activity ->
                val window = activity.window
                assertFalse(
                    WindowCompat.getInsetsController(window, window.decorView)
                        .isAppearanceLightStatusBars
                )
            }
        } finally {
            modes.setApplicationNightMode(UiModeManager.MODE_NIGHT_AUTO)
        }
    }

    @Test
    fun motionBlurSoftensAZoomTransitionAndLeavesHeldFramesSharp() {
        scenario.close()
        val recorded = pageOfText()
        val output = recorded.timeline.outputDuration
        val zoomed =
            recorded.copy(
                zoomSegments =
                    listOf(ZoomSegment(ZOOM_START, output, amount = 3.0, x = 0.5, y = 0.5))
            )
        val blurred = export(zoomed, "blurred.mp4", motionBlur = true)
        val sharp = export(zoomed, "sharp.mp4", motionBlur = false)
        val times = videoSampleTimes(sharp).map { it / 1_000_000.0 }
        assertEquals(times, videoSampleTimes(blurred).map { it / 1_000_000.0 })
        val ramp = StudioLayout.ZOOM_RAMP
        val moving = times.filter { it in ZOOM_START + ramp / 4..ZOOM_START + ramp * 3 / 4 }
        assertTrue("Too few frames inside the zoom ramp: $times", moving.size >= MIN_RAMP_FRAMES)
        val settled = ZOOM_START + ramp + HELD_AFTER
        val held =
            checkNotNull(times.filter { it >= settled }.minOrNull()) {
                "No frame after $settled: $times"
            }
        assertTrue("The held frame at $held is too close to the end", held < output - ramp)
        val softened = moving.map { detail(blurred, it) / detail(sharp, it) }
        assertTrue("$softened", softened.average() < 0.7)
        val kept = detail(blurred, held) / detail(sharp, held)
        assertEquals(1.0, kept, 0.05)
    }

    /** How much a blur softens depends on the picture, so this one is always the same. */
    private fun pageOfText(): StudioProject {
        val projects = app.services.studioProjects
        val page = createBitmap(886, 1920).apply { eraseColor(Color.WHITE) }
        val ink = Paint(Paint.ANTI_ALIAS_FLAG).apply { textSize = 34f }
        with(Canvas(page)) {
            for (line in 1..38) drawText(
                "Every line of this page is sharp enough to read",
                40f,
                line * 50f,
                ink,
            )
        }
        val id = projects.create()
        recordedVideo(app, "page", page.width, page.height, listOf(page to 3_000L))
            .copyTo(projects.screen(id))
        return StudioProject(
            id = id,
            title = "Page",
            createdAt = 0,
            recording =
                StudioRecording(3.0, StudioTrack(page.width, page.height), microphone = true),
        )
    }

    private fun record(turn: Boolean = false, beforeStop: (String) -> Unit = {}): StudioProject {
        compose.onNode(hasContentDescription("Start recording")).performClick()
        acceptCaptureConsent()
        awaitRecording()
        val recording = checkNotNull(app.services.studioProjects.directory("").listFiles()).single()
        val screen = app.services.studioProjects.screen(recording.name)
        awaitRecorded(recording, screen = 3.5, camera = 1.5)
        if (turn) {
            val tests = InstrumentationRegistry.getInstrumentation().context
            app.startActivity(
                Intent()
                    .setClassName(tests.packageName, TurnedActivity::class.java.name)
                    .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            )
            compose.waitUntil(WAIT_MILLIS) { device.displayRotation % 2 == 1 }
            val turnedAt = recordedSeconds(screen)
            compose.waitUntil(SAVE_MILLIS) { recordedSeconds(screen) >= turnedAt + 1.9 }
            device.pressBack()
            compose.waitUntil(WAIT_MILLIS) { device.displayRotation == Surface.ROTATION_0 }
            val backAt = recordedSeconds(screen)
            compose.waitUntil(SAVE_MILLIS) { recordedSeconds(screen) >= backAt + 1 }
        }
        beforeStop(recording.name)
        compose.onNode(hasContentDescription("Stop recording")).performClick()
        compose.waitUntil(SAVE_MILLIS) {
            compose.onAllNodes(hasTestTag("studio-export")).fetchSemanticsNodes().isNotEmpty()
        }
        return app.services.studioProjects.all().single()
    }

    private fun export(
        project: StudioProject,
        name: String,
        motionBlur: Boolean = true,
        captions: CaptionTrack? = null,
    ): File {
        val projects = app.services.studioProjects
        val out = File(app.cacheDir, name)
        val result = CompletableDeferred<StudioExportResult>()
        val scope = MainScope()
        InstrumentationRegistry.getInstrumentation().runOnMainSync {
            startStudioExport(
                app,
                project,
                projects.screen(project.id),
                projects.camera(project.id).takeIf { project.recording.camera != null },
                ExportQuality.HD,
                motionBlur,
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
        return out
    }

    private fun videoSampleTimes(file: File): List<Long> {
        val extractor = MediaExtractor()
        extractor.setDataSource(file.path)
        extractor.selectTrack(
            (0 until extractor.trackCount).first {
                extractor.getTrackFormat(it).getString(MediaFormat.KEY_MIME)!!.startsWith("video")
            }
        )
        val times = mutableListOf<Long>()
        do times += extractor.sampleTime while (extractor.advance())
        extractor.release()
        return times
    }

    private fun frame(retriever: MediaMetadataRetriever, seconds: Double): Bitmap =
        checkNotNull(
            retriever.getFrameAtTime(
                (seconds * 1_000_000).toLong(),
                MediaMetadataRetriever.OPTION_CLOSEST,
            )
        )

    private fun changedInCaptionBand(before: Bitmap, after: Bitmap): Double {
        val top = (before.height * 0.78).toInt()
        val bottom = (before.height * (1 - CaptionSettings.DEFAULT_LIFT)).toInt()
        val left = (before.width * 0.35).toInt()
        val right = (before.width * 0.65).toInt()
        var changed = 0
        for (y in top until bottom) {
            for (x in left until right) {
                val a = before.getPixel(x, y)
                val b = after.getPixel(x, y)
                val difference =
                    abs((a shr 16 and 0xFF) - (b shr 16 and 0xFF)) +
                        abs((a shr 8 and 0xFF) - (b shr 8 and 0xFF)) +
                        abs((a and 0xFF) - (b and 0xFF))
                if (difference > CHANGED) changed++
            }
        }
        return changed.toDouble() / ((bottom - top) * (right - left))
    }

    private fun assertColour(expected: Rgb, pixel: Int) =
        assertTrue(
            "${Integer.toHexString(pixel)} vs $expected",
            abs((pixel shr 16 and 0xFF) - expected.red) < 40 &&
                abs((pixel shr 8 and 0xFF) - expected.green) < 40 &&
                abs((pixel and 0xFF) - expected.blue) < 40,
        )

    private fun detail(file: File, seconds: Double): Double {
        val retriever = MediaMetadataRetriever()
        retriever.setDataSource(file.path)
        val bitmap = frame(retriever, seconds)
        retriever.release()
        val pixels = IntArray(bitmap.width * bitmap.height)
        bitmap.getPixels(pixels, 0, bitmap.width, 0, 0, bitmap.width, bitmap.height)
        fun luma(pixel: Int) =
            (pixel shr 16 and 0xFF) * 299 + (pixel shr 8 and 0xFF) * 587 + (pixel and 0xFF) * 114
        var total = 0L
        for (y in 0 until bitmap.height) {
            for (x in 1 until bitmap.width) {
                val at = y * bitmap.width + x
                total += abs(luma(pixels[at]) - luma(pixels[at - 1]))
            }
        }
        return total.toDouble() / pixels.size
    }

    private fun isRed(pixel: Int): Boolean =
        (pixel shr 16 and 0xFF) > 200 && (pixel shr 8 and 0xFF) < 60 && (pixel and 0xFF) < 60

    private fun trackDuration(file: File, kind: String): Double {
        val extractor = MediaExtractor()
        extractor.setDataSource(file.path)
        val format =
            (0 until extractor.trackCount)
                .map { extractor.getTrackFormat(it) }
                .first { it.getString(MediaFormat.KEY_MIME)!!.startsWith(kind) }
        extractor.release()
        return format.getLong(MediaFormat.KEY_DURATION) / 1_000_000.0
    }

    private fun tracks(file: File): List<String> {
        val extractor = MediaExtractor()
        extractor.setDataSource(file.path)
        val kinds =
            (0 until extractor.trackCount).map {
                extractor.getTrackFormat(it).getString(MediaFormat.KEY_MIME)!!.substringBefore('/')
            }
        extractor.release()
        return kinds
    }

    private fun notificationTexts(): List<String> =
        app.getSystemService(NotificationManager::class.java).activeNotifications.mapNotNull {
            it.notification.extras.getCharSequence(Notification.EXTRA_TEXT)?.toString()
        }

    private fun awaitRecording() =
        awaitStudio("start recording", WAIT_MILLIS) {
            it is StudioRecordingState.Recording
        }

    private fun awaitStudio(
        what: String,
        millis: Long,
        reached: (StudioRecordingState) -> Boolean,
    ) {
        val state = runBlocking {
            withTimeoutOrNull(millis) { StudioRecordingService.current.first(reached) }
        }
        assertNotNull(
            "Studio recording did not $what within $millis ms; it is " +
                "${StudioRecordingService.current.value}. $CAMERA_HINT",
            state,
        )
    }

    private val measured = mutableMapOf<File, Pair<Long, Double>>()

    private fun recordedSeconds(track: File): Double {
        val length = track.length()
        measured[track]?.let { (known, seconds) -> if (known == length) return seconds }
        val copy = track.copyTo(File(app.cacheDir, "so-far.mp4"), overwrite = true)
        val seconds = if (TrackFile.hasVideo(copy)) TrackFile.finish(copy).videoSeconds else 0.0
        measured[track] = length to seconds
        return seconds
    }

    private fun awaitRecorded(recording: File, screen: Double, camera: Double) {
        val projects = app.services.studioProjects
        fun screenSeconds() = recordedSeconds(projects.screen(recording.name))
        fun cameraSeconds() = recordedSeconds(projects.camera(recording.name))
        try {
            compose.waitUntil(SAVE_MILLIS) {
                screenSeconds() >= screen && cameraSeconds() >= camera
            }
        } catch (_: ComposeTimeoutException) {
            fail(
                "After $SAVE_MILLIS ms the recording had ${screenSeconds()} of $screen s of screen " +
                    "and ${cameraSeconds()} of $camera s of camera. $CAMERA_HINT"
            )
        }
    }

    // Swaps the file under an open recording for one that can't be written to, which is what the
    // recorder sees when storage goes away.
    private fun breakWrites(track: File) {
        val readOnly = Os.open("/dev/null", OsConstants.O_RDONLY, 0)
        try {
            val open =
                File("/proc/self/fd").listFiles().orEmpty().filter {
                    try {
                        Os.readlink(it.path) == track.canonicalPath
                    } catch (_: ErrnoException) {
                        false
                    }
                }
            assertEquals(1, open.size)
            Os.dup2(readOnly, open.single().name.toInt())
        } finally {
            Os.close(readOnly)
        }
    }

    private fun continueLastRecording() {
        val resume = hasText("Continue your last recording")
        compose.waitUntil(WAIT_MILLIS) {
            compose.onAllNodes(resume).fetchSemanticsNodes().isNotEmpty()
        }
        compose.onNode(resume).performClick()
        compose.waitUntil(WAIT_MILLIS) {
            compose.onAllNodes(hasTestTag("studio-export")).fetchSemanticsNodes().isNotEmpty()
        }
    }

    private fun awaitServiceCountdown() {
        assertNotNull(
            runBlocking {
                withTimeoutOrNull(2_000) {
                    StudioRecordingService.current.first { it is StudioRecordingState.Counting }
                }
            }
        )
    }

    private fun awaitCountdownCancelButton() {
        compose.waitUntil(2_000) {
            compose.onAllNodes(hasContentDescription("Cancel")).fetchSemanticsNodes().isNotEmpty()
        }
    }

    private fun awaitCountdownCancelled() {
        compose.waitUntil(2_000) {
            compose.onAllNodes(hasContentDescription("Cancel")).fetchSemanticsNodes().isEmpty()
        }
    }

    private fun acceptCaptureConsent() {
        val entireScreen = By.text(ENTIRE_SCREEN)
        val singleApp = device.wait(Until.findObject(By.text(SINGLE_APP)), CHOICE_MILLIS)
        if (singleApp != null) {
            singleApp.click()
            device.wait(Until.findObject(entireScreen), WAIT_MILLIS)?.click()
        }
        val start = device.wait(Until.findObject(By.text(START)), WAIT_MILLIS)
        assertNotNull(start)
        start.click()
    }

    private companion object {
        const val WAIT_MILLIS = 10_000L
        const val SAVE_MILLIS = 20_000L
        const val SECOND_STRETCH = 1.5
        const val BLUE_SHARE = 0.08
        const val DRAG_STEP = 80f
        const val EXPORT_MILLIS = 120_000L
        const val CHOICE_MILLIS = 3_000L
        const val METADATA_WIDTH = MediaMetadataRetriever.METADATA_KEY_VIDEO_WIDTH
        const val METADATA_HEIGHT = MediaMetadataRetriever.METADATA_KEY_VIDEO_HEIGHT
        const val AUDIO_SLACK = 0.15
        const val CHANGED = 60
        const val CAMERA_ONLY_MIN = 16.0
        const val ZOOM_START = 0.5
        const val MIN_RAMP_FRAMES = 3
        const val HELD_AFTER = 0.3
        const val CAMERA_LAG = 0.04
        const val CAMERA_HINT =
            "If the emulator camera stopped delivering frames, cold-boot the emulator."

        // MediaMuxer repeats the previous capture gap as the last sample's duration, and an idle
        // screen can hold a frame for 500 ms.
        const val TRACK_SLACK = 0.55
        const val RECORDING_SLACK = 1.0
        val KEPT_NOTIFICATION = Regex("Couldn't finish saving, [0-9]+ s kept")
        val SINGLE_APP: Pattern =
            Pattern.compile("A single app|Share one app", Pattern.CASE_INSENSITIVE)
        val ENTIRE_SCREEN: Pattern =
            Pattern.compile("(Share )?(Entire|Full) screen", Pattern.CASE_INSENSITIVE)
        val START: Pattern =
            Pattern.compile("Start( now| recording)?|Share screen", Pattern.CASE_INSENSITIVE)
    }
}
