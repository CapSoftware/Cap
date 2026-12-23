package so.cap.mobile

import android.Manifest
import android.content.Intent
import android.os.Build
import android.os.ParcelFileDescriptor
import androidx.compose.runtime.snapshotFlow
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import java.util.concurrent.CompletableFuture
import java.util.concurrent.TimeUnit
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.filterNotNull
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import so.cap.mobile.services.AppStatusBar
import so.cap.mobile.services.LiveRecording
import so.cap.mobile.services.LiveRecordings
import so.cap.mobile.services.MicrophoneStatus
import so.cap.mobile.services.RecordingEnd
import so.cap.mobile.services.RecordingKind
import so.cap.mobile.services.RecordingLink
import so.cap.mobile.services.RecordingStage
import so.cap.mobile.services.ScreenCaptureConsent
import so.cap.mobile.services.ScreenRecordingService
import so.cap.mobile.services.ScreenRecordingState
import so.cap.mobile.services.StudioRecordingService
import so.cap.mobile.services.StudioRecordingState

@RunWith(AndroidJUnit4::class)
class RecordingEngineTest {
    @get:Rule(order = FreshAppState.OUTERMOST) val fresh = FreshAppState()

    private val app = ApplicationProvider.getApplicationContext<CapApplication>()
    private val relay =
        FixtureRelay(
            InstrumentationRegistry.getArguments().getString("capFixtureUrl")
                ?: "http://localhost:4310"
        )
    private lateinit var scenario: ActivityScenario<MainActivity>

    @Before
    fun openCap() {
        shell("appops set ${app.packageName} PROJECT_MEDIA allow")
        recordWithoutTheOverlay(app)
        val automation = InstrumentationRegistry.getInstrumentation().uiAutomation
        automation.grantRuntimePermission(app.packageName, Manifest.permission.RECORD_AUDIO)
        automation.grantRuntimePermission(app.packageName, Manifest.permission.CAMERA)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            automation.grantRuntimePermission(
                app.packageName,
                Manifest.permission.POST_NOTIFICATIONS,
            )
        }
        relay.createsRecordings = true
        LiveRecordings.seen()
        scenario =
            ActivityScenario.launch(
                Intent(app, MainActivity::class.java)
                    .putExtra(LaunchArguments.API_BASE_URL, relay.origin)
                    .putExtra(
                        LaunchArguments.DEBUG_SESSION,
                        "0f3a5c2e-6b4d-4a7f-9e1c-2d3b4a5c6d7e:user_richie",
                    )
            )
    }

    @After
    fun signOut() {
        runBlocking {
            ScreenRecordingService.discard(app)
            StudioRecordingService.discard(app)
        }
        scenario.close()
        relay.close()
        app.services.vault.clear()
        app.services.studioProjects.removeAll()
        shell("appops set ${app.packageName} PROJECT_MEDIA default")
    }

    private fun shell(command: String) {
        ParcelFileDescriptor.AutoCloseInputStream(
                InstrumentationRegistry.getInstrumentation()
                    .uiAutomation
                    .executeShellCommand(command)
            )
            .use { it.readBytes() }
    }

    private fun consent(): Intent {
        val answer = CompletableFuture<Intent?>()
        scenario.onActivity { activity ->
            activity.activityResultRegistry
                .register("recording-engine-test", ScreenCaptureConsent(), answer::complete)
                .launch(Unit)
        }
        return checkNotNull(answer.get(WAIT_SECONDS, TimeUnit.SECONDS))
    }

    private fun startInstant(countdownSeconds: Int = 0, microphone: Boolean = true) =
        ScreenRecordingService.start(
            app,
            consent(),
            microphone = microphone,
            camera = false,
            overlay = false,
            folderId = null,
            quality = 720,
            framesPerSecond = 30,
            countdownSeconds = countdownSeconds,
        )

    private fun startStudio(countdownSeconds: Int = 0) =
        StudioRecordingService.start(
            app,
            consent(),
            camera = false,
            microphone = true,
            statusBar = AppStatusBar(0, false),
            overlay = false,
            quality = 720,
            framesPerSecond = 30,
            countdownSeconds = countdownSeconds,
        )

    private fun <T> within(block: suspend () -> T): T = runBlocking {
        withTimeout(WAIT_SECONDS * 1_000) { block() }
    }

    private suspend fun LiveRecording.reaches(stage: RecordingStage) = snapshotFlow {
        this.stage
    }
        .first { it == stage }

    @Test
    fun anInstantRecordingTellsTheTruthFromCountdownToTheEnd() {
        startInstant(countdownSeconds = 1)
        val live = within { LiveRecordings.current.filterNotNull().first() }
        assertEquals(RecordingKind.INSTANT, live.kind)
        assertEquals(0L, live.elapsedMillis())
        within { live.reaches(RecordingStage.RECORDING) }
        assertEquals(MicrophoneStatus.ON, live.microphone)
        val link = within {
            snapshotFlow { live.link }.first { it is RecordingLink.Live }
        }
        assertTrue((link as RecordingLink.Live).url.isNotEmpty())
        within {
            snapshotFlow { live.transfer }.first { it.uploadedBytes > 0 }
        }
        assertTrue(live.elapsedMillis() > 0)
        assertTrue(checkNotNull(live.space).seconds > 0)

        ScreenRecordingService.togglePause(app)
        within { live.reaches(RecordingStage.PAUSED) }
        val paused = live.elapsedMillis()
        within { delay(200) }
        assertEquals(paused, live.elapsedMillis())
        ScreenRecordingService.toggleMicrophone(app)
        within {
            snapshotFlow { live.microphone }.first { it == MicrophoneStatus.MUTED }
        }
        ScreenRecordingService.togglePause(app)
        within { live.reaches(RecordingStage.RECORDING) }

        ScreenRecordingService.stop(app)
        val ended = within { LiveRecordings.ended.filterNotNull().first() }
        assertEquals(RecordingEnd.STOPPED, ended.end)
        assertTrue(ended.kept)
        assertNull(LiveRecordings.current.value)
        within { ScreenRecordingService.current.first { it == ScreenRecordingState.Idle } }
    }

    @Test
    fun turningTheScreenOffKeepsAStudioRecordingAndSaysWhy() {
        startStudio()
        val live = within { LiveRecordings.current.filterNotNull().first() }
        assertEquals(RecordingLink.StaysOnPhone, live.link)
        within { live.reaches(RecordingStage.RECORDING) }
        within { while (live.elapsedMillis() < 1_500) delay(50) }
        try {
            shell("input keyevent KEYCODE_SLEEP")
            val ended = within { LiveRecordings.ended.filterNotNull().first() }
            assertEquals(RecordingEnd.PHONE_LOCKED, ended.end)
            assertTrue(ended.kept)
        } finally {
            shell("input keyevent KEYCODE_WAKEUP")
            shell("wm dismiss-keyguard")
        }
        val saved = within {
            StudioRecordingService.current.first { it is StudioRecordingState.Saved }
        }
        val project =
            checkNotNull(
                app.services.studioProjects.load((saved as StudioRecordingState.Saved).projectId)
            )
        assertTrue(project.recording.duration >= 1.0)
        StudioRecordingService.opened(project.id)
    }

    private companion object {
        const val WAIT_SECONDS = 60L
    }
}
