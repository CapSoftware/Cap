package so.cap.mobile.features.record

import java.time.LocalDateTime
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import kotlin.concurrent.thread
import kotlin.time.Duration.Companion.hours
import kotlin.time.Duration.Companion.minutes
import kotlin.time.Duration.Companion.seconds
import kotlin.time.TestTimeSource
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import so.cap.kit.CapApi
import so.cap.kit.RecordedSegment
import so.cap.kit.RecordingJob
import so.cap.kit.RecordingTrack
import so.cap.kit.RecordingUploads
import so.cap.kit.SnapshotCache
import so.cap.kit.UploadEngine
import so.cap.media.CameraCapture.Facing
import so.cap.media.SegmentWriterException
import so.cap.mobile.app.ApiServer
import so.cap.mobile.app.ApiServer.Companion.json
import so.cap.mobile.app.ModelClock
import so.cap.mobile.app.RecordedRequest
import so.cap.mobile.app.RecordingCoordinator
import so.cap.mobile.app.RecordingDefaults
import so.cap.mobile.app.Reply
import so.cap.mobile.app.Samples
import so.cap.mobile.app.SessionModel
import so.cap.mobile.services.ScreenRecordingState

class RecordModelTest {
    @get:Rule val folder = TemporaryFolder()

    private val clock = ModelClock()
    private val time = TestTimeSource()
    private val uploadScope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private val created = CompletableDeferred<Unit>()
    private val deleted = CompletableDeferred<String>()
    private val commands = mutableListOf<RecorderCommand>()
    private var uploadsStarted = 0
    private var server: ApiServer? = null
    private var planFails = false
    private var planHeld: CompletableDeferred<Unit>? = null
    private val cache by lazy { folder.newFolder("cache") }

    @After
    fun stop() {
        uploadScope.cancel()
        server?.close()
    }

    private fun answer(pro: Boolean): (RecordedRequest) -> Reply = { request ->
        when {
            request.path == "/api/desktop/plan" && planFails -> json("{}", status = 503)
            request.path == "/api/desktop/plan" -> {
                planHeld?.let { runBlocking { it.await() } }
                json(Samples.plan(upgraded = pro))
            }
            request.method == "POST" && request.path == "/api/mobile/recordings" -> {
                created.complete(Unit)
                json("""{"id":"cap_rec","shareUrl":"https://cap.so/s/cap_rec"}""")
            }
            request.method == "DELETE" -> {
                deleted.complete(request.path)
                json("{}")
            }
            else -> json("{}", status = 503)
        }
    }

    private class World(
        val model: RecordModel,
        val session: SessionModel,
        val recordings: RecordingUploads,
        val coordinator: RecordingCoordinator,
        val plan: Job,
    )

    private fun world(
        pro: Boolean = false,
        folderId: String? = null,
        defaults: RecordingDefaults = RecordingDefaults(),
        capVideoFrameRate: (Int, Int, Int) -> Int? = { _, _, fps -> fps },
    ): World {
        val started = ApiServer(answer(pro))
        server = started
        val api = CapApi(started.environment, "Cap-Android/test", credentials = { Samples.richie })
        val session = SessionModel(api, SnapshotCache(cache), Samples.richie, clock.scope)
        val plan = session.refreshPlan()
        if (planHeld == null) runBlocking { plan.join() }
        val recordings =
            RecordingUploads(
                root = folder.newFolder("recordings"),
                api = api,
                engine = UploadEngine(started.environment),
                currentUserId = { Samples.richie.userId },
                scope = uploadScope,
            )
        val coordinator =
            RecordingCoordinator(
                recordings,
                api,
                clock.scope,
                clipboard = {},
                startUploads = { uploadsStarted++ },
                stopScreenRecording = { _, _ -> },
                saveVideo = { _, _ -> false },
            )
        coordinator.session = session
        val model =
            RecordModel(
                session,
                recordings,
                coordinator,
                folderId,
                clock.scope,
                time,
                now = { LocalDateTime.of(2026, 12, 1, 9, 30) },
                defaults = defaults,
                capVideoFrameRate = capVideoFrameRate,
            )
        clock.scope.launch { model.commands.collect { commands += it } }
        return World(model, session, recordings, coordinator, plan)
    }

    private fun World.ready() {
        model.prepare(cameraGranted = true, microphoneGranted = true)
        model.cameraRunning(Facing.FRONT)
    }

    private fun World.record(): RecordingJob {
        ready()
        runBlocking { model.record() }
        return (commands.last() as RecorderCommand.Start).job
    }

    @Test
    fun withoutTheCameraPermissionTheRecorderIsBlocked() {
        val world = world()
        world.model.prepare(cameraGranted = false, microphoneGranted = true)

        assertEquals(RecordPhase.CameraDenied, world.model.phase)
        assertEquals(emptyList<RecorderCommand>(), commands)
    }

    @Test
    fun grantingTheCameraLaterOpensTheFrontCameraWithoutTheMicrophone() {
        val world = world()
        world.model.prepare(cameraGranted = false, microphoneGranted = false)
        world.model.prepare(cameraGranted = true, microphoneGranted = false)

        assertEquals(RecordPhase.Preparing, world.model.phase)
        assertEquals(listOf(RecorderCommand.Open(Facing.FRONT)), commands)
        world.model.cameraRunning(Facing.FRONT)
        assertEquals(RecordPhase.Ready, world.model.phase)
        assertFalse(world.model.hasMicrophone)
    }

    @Test
    fun aCameraThatFailsToStartMakesTheRecorderUnavailable() {
        val world = world()
        world.model.prepare(cameraGranted = true, microphoneGranted = true)
        world.model.cameraFailed("This device's camera isn't available.")

        assertEquals(
            RecordPhase.Unavailable("This device's camera isn't available."),
            world.model.phase,
        )
        runBlocking { world.model.record() }
        assertEquals(listOf(RecorderCommand.Open(Facing.FRONT)), commands)
    }

    @Test
    fun disconnectingWhileOpeningTheCameraWaitsForRetry() {
        val world = world()
        val open = RecorderCommand.Open(Facing.FRONT)
        world.model.prepare(cameraGranted = true, microphoneGranted = true)
        world.model.cameraInterrupted()

        assertEquals(RecordPhase.Unavailable("The camera disconnected."), world.model.phase)
        runBlocking { world.model.record() }
        assertEquals(listOf(open), commands)

        world.model.prepare(cameraGranted = true, microphoneGranted = true)
        assertEquals(RecordPhase.Preparing, world.model.phase)
        world.model.cameraRunning(Facing.FRONT)
        assertEquals(RecordPhase.Ready, world.model.phase)
        assertEquals(listOf(open, open), commands)
        assertTrue(world.recordings.jobs.isEmpty())
    }

    @Test
    fun aLateDisconnectAfterClosingTheCameraDoesNotOfferRetry() {
        val world = world()
        world.model.prepare(cameraGranted = true, microphoneGranted = true)
        world.model.pause()
        world.model.cameraInterrupted()

        assertEquals(RecordPhase.Preparing, world.model.phase)
        assertEquals(listOf(RecorderCommand.Open(Facing.FRONT), RecorderCommand.Close), commands)
    }

    @Test
    fun retryingAnInterruptedReopenCannotStartAnEarlierRecording() {
        val probing = CountDownLatch(1)
        val resume = CountDownLatch(1)
        val world =
            world(
                capVideoFrameRate = { _, _, fps ->
                    probing.countDown()
                    check(resume.await(5, TimeUnit.SECONDS))
                    fps
                }
            )
        world.ready()
        runBlocking {
            val recording = launch(Dispatchers.Default) { world.model.record() }
            try {
                assertTrue(probing.await(5, TimeUnit.SECONDS))
                world.model.cameraInterrupted()
                assertEquals(RecordPhase.Preparing, world.model.phase)
                world.model.cameraInterrupted()
                assertTrue(world.model.phase is RecordPhase.Unavailable)
                world.ready()
            } finally {
                resume.countDown()
            }
            recording.join()
        }

        assertEquals(RecordPhase.Ready, world.model.phase)
        assertFalse(commands.any { it is RecorderCommand.Start })
        assertTrue(world.recordings.jobs.isEmpty())
    }

    @Test
    fun recordingStartsAJobAndCreatesTheCapWhileTheFirstFramesAreEncoded() {
        val world = world(folderId = "folder_1")
        val job = world.record()

        assertTrue(world.model.phase is RecordPhase.Recording)
        assertEquals(RecordingJob.Format(1080, 1920, 60), job.format)
        assertEquals("folder_1", job.folderId)
        assertTrue(job.hasAudio)
        assertEquals(Samples.richie.userId, job.userId)
        assertTrue(job.title.startsWith("Cap Recording "))
        assertEquals(RecordingJob.Phase.RECORDING, world.recordings.job(job.id)?.phase)
        runBlocking { created.await() }
    }

    @Test
    fun pausingDuringTheFormatProbeDoesNotStartTheRecording() {
        val probeStarted = CountDownLatch(1)
        val finishProbe = CountDownLatch(1)
        val world =
            world(
                capVideoFrameRate = { _, _, fps ->
                    probeStarted.countDown()
                    finishProbe.await(5, TimeUnit.SECONDS)
                    fps
                }
            )
        world.ready()

        val recording = thread { runBlocking { world.model.record() } }
        assertTrue(probeStarted.await(5, TimeUnit.SECONDS))
        world.model.pause()
        finishProbe.countDown()
        recording.join(5_000)

        assertFalse(recording.isAlive)
        assertEquals(RecordPhase.Preparing, world.model.phase)
        assertFalse(commands.any { it is RecorderCommand.Start })
        assertTrue(world.recordings.jobs.isEmpty())
    }

    @Test
    fun pausingACameraRecordingFreezesItsClockAndResumesTheWriter() {
        val world = world()
        world.record()

        time += 2.seconds
        world.model.toggleRecordingPause()
        var recording = world.model.phase as RecordPhase.Recording
        assertTrue(recording.paused)
        assertEquals(RecorderCommand.SetPaused(true), commands.last())
        assertEquals(2.seconds, recording.elapsedNow())

        time += 3.seconds
        assertEquals(2.seconds, recording.elapsedNow())
        world.model.toggleRecordingPause()
        recording = world.model.phase as RecordPhase.Recording
        assertFalse(recording.paused)
        assertEquals(RecorderCommand.SetPaused(false), commands.last())

        time += 1.seconds
        assertEquals(3.seconds, recording.elapsedNow())
    }

    @Test
    fun missingMicrophonePermissionDoesNotBecomeTheRecordingPreference() {
        val world = world()
        world.model.prepare(cameraGranted = true, microphoneGranted = false)

        assertFalse(world.model.hasMicrophone)
        assertTrue(world.model.screenMicrophone)

        world.model.updateMicrophonePermission(true)

        assertTrue(world.model.hasMicrophone)
        assertTrue(world.model.screenMicrophone)
    }

    @Test
    fun aFailedCameraMicrophoneCannotBeEnabledByPausingOrToggling() {
        val world = world()
        val job = world.record()

        world.model.microphoneStartFailed(job.id)

        assertTrue(world.model.isRecording)
        assertTrue(world.model.hasMicrophone)
        assertNull(world.model.cameraMicrophoneOn)
        assertEquals(
            "Microphone unavailable. Recording video without sound.",
            world.session.toasts.current.value?.message,
        )
        world.model.toggleRecordingPause()
        world.model.toggleScreenMicrophone()
        world.model.toggleRecordingPause()
        world.model.toggleScreenMicrophone()
        assertNull(world.model.cameraMicrophoneOn)
        assertTrue(commands.none { it is RecorderCommand.SetMicrophone })

        world.model.stop()
        world.model.recordingFinished(Result.success(4.0))
        assertEquals(RecordingJob.Phase.UPLOADING, world.recordings.job(job.id)?.phase)
        runBlocking { world.model.record() }
        world.model.microphoneStartFailed(job.id)
        assertEquals(true, world.model.cameraMicrophoneOn)
    }

    @Test
    fun aFailedMutedCameraInputIsDifferentFromAWorkingMutedInput() {
        val world = world(defaults = RecordingDefaults(microphoneOn = false))
        val job = world.record()
        assertEquals(false, world.model.cameraMicrophoneOn)

        world.model.microphoneStartFailed(job.id)
        world.model.toggleScreenMicrophone()

        assertNull(world.model.cameraMicrophoneOn)
        assertTrue(commands.none { it is RecorderCommand.SetMicrophone })
        world.model.discard()
        runBlocking { world.model.record() }
        assertEquals(false, world.model.cameraMicrophoneOn)
        world.model.toggleScreenMicrophone()
        assertEquals(true, world.model.cameraMicrophoneOn)
        assertEquals(RecorderCommand.SetMicrophone(true), commands.last())
    }

    @Test
    fun theMicrophoneCanBeMutedAndRestoredDuringACameraRecording() {
        val world = world()
        world.record()

        world.model.toggleScreenMicrophone()
        assertFalse(world.model.screenMicrophone)
        assertEquals(RecorderCommand.SetMicrophone(false), commands.last())

        world.model.toggleScreenMicrophone()
        assertTrue(world.model.screenMicrophone)
        assertEquals(RecorderCommand.SetMicrophone(true), commands.last())
    }

    @Test
    fun recordingUsesTheSavedCameraQualityAndFrameRate() {
        val world =
            world(
                defaults =
                    RecordingDefaults(
                        quality = 720,
                        framesPerSecond = 30,
                        countdownSeconds = 0,
                        cameraOn = true,
                        microphoneOn = true,
                    )
            )
        val job = world.record()

        assertEquals(RecordingJob.Format(720, 1280, 30), job.format)
    }

    @Test
    fun recordingFallsBackWhenTheEncoderCannotUseTheSavedFormat() {
        val world =
            world(
                defaults = RecordingDefaults(quality = 1440, framesPerSecond = 60),
                capVideoFrameRate = { width, _, fps -> fps.takeIf { width <= 1080 && fps <= 30 } },
            )
        val job = world.record()

        assertEquals(RecordingJob.Format(1080, 1920, 30), job.format)
    }

    @Test
    fun aRecordingStartedMutedKeepsAnAudioTrackThatCanBeUnmuted() {
        val world = world(defaults = RecordingDefaults(microphoneOn = false))
        val job = world.record()
        val start = commands.last() as RecorderCommand.Start

        assertTrue(job.hasAudio)
        assertFalse(start.microphoneOn)
        world.model.toggleScreenMicrophone()
        assertEquals(RecorderCommand.SetMicrophone(true), commands.last())
    }

    @Test
    fun theMicrophoneSwitchOverridesASilentDefault() {
        val world = world(defaults = RecordingDefaults(microphoneOn = false))
        world.ready()
        world.model.toggleScreenMicrophone()
        runBlocking { world.model.record() }

        val job = (commands.last() as RecorderCommand.Start).job
        assertTrue(job.hasAudio)
    }

    @Test
    fun theMicrophoneSwitchOverridesAnEnabledDefault() {
        val world = world(defaults = RecordingDefaults(microphoneOn = true))
        world.ready()
        world.model.toggleScreenMicrophone()
        runBlocking { world.model.record() }

        val start = commands.last() as RecorderCommand.Start
        assertTrue(start.job.hasAudio)
        assertFalse(start.microphoneOn)
    }

    @Test
    fun stoppingHandsTheRecordingToTheUploadsAndStaysReady() {
        val world = world()
        val job = world.record()
        world.model.stop()

        assertEquals(RecordPhase.Finishing, world.model.phase)
        assertEquals(RecorderCommand.Stop, commands.last())
        world.model.stop()
        assertEquals(1, commands.count { it == RecorderCommand.Stop })

        world.model.recordingFinished(Result.success(4.0))
        assertEquals(RecordPhase.Ready, world.model.phase)
        val saved = world.recordings.job(job.id)
        assertEquals(RecordingJob.Phase.UPLOADING, saved?.phase)
        assertEquals(4.0, saved?.durationSeconds)
        assertEquals(1, uploadsStarted)
        assertEquals(job.id, world.coordinator.recent.first().jobId)
    }

    @Test
    fun aRecordingUnderOneSecondIsDiscardedAndItsCapDeleted() {
        val world = world()
        val job = world.record()
        runBlocking { created.await() }
        world.model.stop()
        world.model.recordingFinished(Result.success(0.6))

        assertEquals(RecordPhase.Ready, world.model.phase)
        assertEquals("Recording was too short", world.session.toasts.current.value?.message)
        assertNull(world.recordings.job(job.id))
        assertEquals("/api/mobile/caps/cap_rec", runBlocking { deleted.await() })
        assertEquals(0, uploadsStarted)
    }

    @Test
    fun aWriterErrorKeepsTheSegmentsAlreadyOnDisk() {
        val world = world()
        val job = world.record()
        world.recordings.add(RecordedSegment(RecordingTrack.VIDEO, 1, 2.0, 10), job.id)
        world.recordings.add(RecordedSegment(RecordingTrack.VIDEO, 2, 1.5, 10), job.id)
        world.model.recordingFailed(
            "Cap couldn't save the recording. Free up some space and try again."
        )

        assertEquals(RecordPhase.Finishing, world.model.phase)
        assertEquals(
            "Cap couldn't save the recording. Free up some space and try again.",
            world.session.toasts.current.value?.message,
        )
        world.model.recordingFinished(Result.failure(IllegalStateException()))
        assertEquals(3.5, world.recordings.job(job.id)?.durationSeconds)
    }

    @Test
    fun anEncoderThatNeverFinishesSavesWhatWasKeptAndSaysSo() {
        val world = world()
        val job = world.record()
        world.recordings.add(RecordedSegment(RecordingTrack.VIDEO, 1, 2.0, 10), job.id)
        world.recordings.add(RecordedSegment(RecordingTrack.VIDEO, 2, 1.5, 10), job.id)
        world.model.stop()

        world.model.recordingFinished(
            Result.failure(
                SegmentWriterException(SegmentWriterException.Reason.UNFINISHED, keptSeconds = 3.5)
            )
        )

        assertEquals(RecordPhase.Ready, world.model.phase)
        assertEquals(
            "Couldn't finish saving, 3 s kept",
            world.session.toasts.current.value?.message,
        )
        assertEquals(3.5, world.recordings.job(job.id)?.durationSeconds)
    }

    @Test
    fun theFreePlanStopsTheRecordingAtFiveMinutes() {
        val world = world(pro = false)
        world.record()

        assertEquals(300.seconds, world.model.limit)
        clock.advance(299.seconds)
        assertTrue(world.model.phase is RecordPhase.Recording)
        clock.advance(1.seconds)
        assertEquals(RecordPhase.Finishing, world.model.phase)
        assertEquals(RecorderCommand.Stop, commands.last())
        assertEquals(
            "Stopped at 5 minutes, the free plan limit. Cap Pro has no limit.",
            world.session.toasts.current.value?.message,
        )
    }

    @Test
    fun pausingDoesNotConsumeTheFreeRecordingAllowance() {
        val world = world(pro = false)
        world.record()

        time += 1.minutes
        clock.advance(1.minutes)
        world.model.toggleRecordingPause()
        time += 4.minutes
        clock.advance(4.minutes)
        assertTrue(world.model.phase is RecordPhase.Recording)

        world.model.toggleRecordingPause()
        time += 239.seconds
        clock.advance(239.seconds)
        assertTrue(world.model.phase is RecordPhase.Recording)
        time += 1.seconds
        clock.advance(1.seconds)

        assertEquals(RecordPhase.Finishing, world.model.phase)
    }

    @Test
    fun capProHasNoLimit() {
        val world = world(pro = true)
        world.record()

        assertNull(world.model.limit)
        clock.advance(2.hours)
        assertTrue(world.model.phase is RecordPhase.Recording)
    }

    @Test
    fun capProKeepsNoLimitWhenThePlanCannotBeFetched() {
        val earlier = ApiServer(answer(pro = true))
        try {
            val api =
                CapApi(earlier.environment, "Cap-Android/test", credentials = { Samples.richie })
            val session = SessionModel(api, SnapshotCache(cache), Samples.richie, clock.scope)
            runBlocking { session.refreshPlan().join() }
        } finally {
            earlier.close()
        }
        planFails = true
        val world = world()
        world.record()

        assertNull(world.model.limit)
        clock.advance(10.minutes)
        assertTrue(world.model.phase is RecordPhase.Recording)
    }

    @Test
    fun aProPlanConfirmedDuringARecordingLiftsTheFiveMinuteStop() {
        val held = CompletableDeferred<Unit>()
        planHeld = held
        val world = world(pro = true)
        world.record()
        assertEquals(300.seconds, world.model.limit)

        held.complete(Unit)
        runBlocking { world.session.refreshPlan().join() }
        clock.advance(300.seconds)

        assertNull(world.model.limit)
        assertTrue(world.model.phase is RecordPhase.Recording)
    }

    @Test
    fun stoppingBeforeTheLimitCancelsIt() {
        val world = world(pro = false)
        world.record()
        clock.advance(200.seconds)
        world.model.stop()
        world.model.recordingFinished(Result.success(200.0))
        runBlocking { world.model.record() }
        clock.advance(150.seconds)

        assertTrue(world.model.phase is RecordPhase.Recording)
    }

    @Test
    fun discardingThrowsTheRecordingAwayWithItsCap() {
        val world = world()
        val job = world.record()
        runBlocking { created.await() }
        world.model.discard()

        assertEquals(RecorderCommand.Cancel, commands.last { it !is RecorderCommand.Rotate })
        assertEquals(RecordPhase.Ready, world.model.phase)
        assertNull(world.recordings.job(job.id))
        assertEquals("/api/mobile/caps/cap_rec", runBlocking { deleted.await() })
        world.model.recordingFinished(Result.success(5.0))
        assertEquals(0, uploadsStarted)
    }

    @Test
    fun leavingTheRecorderWhileRecordingDiscardsTheRecording() {
        val world = world()
        val job = world.record()
        world.model.teardown()

        assertTrue(RecorderCommand.Cancel in commands)
        assertEquals(RecorderCommand.Close, commands.last())
        assertNull(world.recordings.job(job.id))
    }

    @Test
    fun anUploadFailureStopsOnceAndKeepsTheBufferedCameraMedia() {
        val world = world()
        val job = world.record()
        world.model.uploadFailed(job.id)
        world.model.stop()
        world.model.uploadFailed(job.id)

        assertEquals(RecordPhase.Finishing, world.model.phase)
        assertEquals(1, commands.count { it == RecorderCommand.Stop })
        assertTrue(RecordingUploads.isActive(job.id))
        world.recordings.add(RecordedSegment(RecordingTrack.VIDEO, 1, 1.5, 10), job.id)
        world.model.recordingFinished(Result.success(1.5))

        assertEquals(1.5, world.recordings.job(job.id)?.durationSeconds)
        assertFalse(RecordingUploads.isActive(job.id))
        assertEquals(job.id, world.coordinator.afterItem()?.jobId)
        assertEquals(RecordPhase.Ready, world.model.phase)
    }

    @Test
    fun anUploadThatFailsWhileRecordingDiscardsTheRecording() {
        val world = world()
        val job = world.record()
        world.model.uploadFailed("another")
        assertTrue(world.model.phase is RecordPhase.Recording)

        world.model.uploadFailed(job.id)
        assertEquals(RecorderCommand.Stop, commands.last())
        assertEquals(RecordPhase.Finishing, world.model.phase)
        world.model.recordingFinished(Result.success(0.0))
        assertNull(world.recordings.job(job.id))
        assertEquals(RecordPhase.Ready, world.model.phase)
    }

    @Test
    fun anInterruptedCameraStopsTheRecordingAndKeepsIt() {
        val world = world()
        val job = world.record()
        world.model.cameraInterrupted()

        assertEquals(RecordPhase.Finishing, world.model.phase)
        world.model.recordingFinished(Result.success(3.0))
        assertEquals(RecordingJob.Phase.UPLOADING, world.recordings.job(job.id)?.phase)
        assertEquals(RecordPhase.Preparing, world.model.phase)
        assertEquals(RecorderCommand.Open(Facing.FRONT), commands.last())
    }

    @Test
    fun aCameraThatFailsWhileRecordingStopsTheRecording() {
        val world = world()
        world.record()
        world.model.cameraFailed("The camera stopped unexpectedly.")

        assertEquals(RecordPhase.Finishing, world.model.phase)
    }

    @Test
    fun goingToTheBackgroundStopsTheRecordingAndClosesTheCamera() {
        val world = world()
        val job = world.record()
        world.model.pause()

        assertEquals(RecordPhase.Finishing, world.model.phase)
        assertEquals(listOf(RecorderCommand.Stop, RecorderCommand.Close), commands.takeLast(2))
        world.model.recordingFinished(Result.success(3.0))
        assertEquals(RecordingJob.Phase.UPLOADING, world.recordings.job(job.id)?.phase)
        assertEquals(RecordPhase.Preparing, world.model.phase)
        assertEquals(RecorderCommand.Close, commands.last { it !is RecorderCommand.Rotate })

        world.model.prepare(cameraGranted = true, microphoneGranted = true)
        assertEquals(RecorderCommand.Open(Facing.FRONT), commands.last())
    }

    @Test
    fun aFlipThatFailsReopensTheCameraThatWasRunning() {
        val world = world()
        world.ready()
        world.model.flip()
        assertTrue(world.model.isFlipping)
        assertEquals(RecorderCommand.Flip, commands.last())
        world.model.flip()
        assertEquals(1, commands.count { it == RecorderCommand.Flip })

        world.model.cameraFailed("This device's camera isn't available.")
        assertFalse(world.model.isFlipping)
        assertEquals(RecordPhase.Ready, world.model.phase)
        assertEquals(RecorderCommand.Open(Facing.FRONT), commands.last())
    }

    @Test
    fun flippingWorksWhileRecordingButNotWhilePreparing() {
        val world = world()
        world.model.prepare(cameraGranted = true, microphoneGranted = true)
        world.model.flip()
        assertFalse(RecorderCommand.Flip in commands)

        world.model.cameraRunning(Facing.FRONT)
        runBlocking { world.model.record() }
        world.model.flip()
        world.model.cameraRunning(Facing.BACK)
        assertEquals(Facing.BACK, world.model.facing)
        assertTrue(world.model.phase is RecordPhase.Recording)
    }

    @Test
    fun aRecordingKeepsTheShapeItStartedWith() {
        val world = world()
        world.ready()
        world.model.setDisplayRotation(90)
        runBlocking { world.model.record() }
        val job = (commands.last() as RecorderCommand.Start).job
        assertEquals(RecordingJob.Format(1920, 1080, 60), job.format)

        world.model.setDisplayRotation(0)
        assertEquals(RecorderCommand.Rotate(90), commands.last { it is RecorderCommand.Rotate })
        world.model.setDisplayRotation(270)
        assertEquals(RecorderCommand.Rotate(270), commands.last())

        world.model.stop()
        world.model.recordingFinished(Result.success(2.0))
        world.model.setDisplayRotation(0)
        assertEquals(RecorderCommand.Rotate(0), commands.last())
    }

    @Test
    fun aRecordingThatCannotStartIsThrownAway() {
        val world = world()
        val job = world.record()
        world.model.recordingCouldNotStart("The camera's video couldn't be encoded.")

        assertEquals(RecordPhase.Ready, world.model.phase)
        assertNull(world.recordings.job(job.id))
        assertEquals(
            "The camera's video couldn't be encoded.",
            world.session.toasts.current.value?.message,
        )
    }

    @Test
    fun choosingScreenClosesTheCameraAndRecordingAsksForConsent() {
        val world = world()
        world.ready()
        val screen = mutableListOf<ScreenCommand>()
        clock.scope.launch { world.model.screenCommands.collect { screen += it } }
        world.model.choose(RecordMode.SCREEN)

        assertEquals(RecordMode.SCREEN, world.model.mode)
        assertEquals(RecorderCommand.Close, commands.last())
        assertTrue(world.model.screenMicrophone)
        world.model.stopScreen()
        world.model.recordScreen()
        assertEquals(listOf<ScreenCommand>(ScreenCommand.AskConsent), screen)
    }

    @Test
    fun whileTheScreenIsRecordedTheModeStaysAndRecordStops() {
        val world = world()
        world.ready()
        val screen = mutableListOf<ScreenCommand>()
        clock.scope.launch { world.model.screenCommands.collect { screen += it } }
        world.model.choose(RecordMode.SCREEN)
        world.model.screenChanged(ScreenRecordingState.Recording(startedAt = 0))

        world.model.choose(RecordMode.CAMERA)
        world.model.recordScreen()
        world.model.toggleScreenMicrophone()
        assertEquals(RecordMode.SCREEN, world.model.mode)
        assertTrue(world.model.screenMicrophone)
        world.model.stopScreen()
        assertEquals(listOf<ScreenCommand>(ScreenCommand.Stop), screen)

        world.model.screenChanged(ScreenRecordingState.Idle)
        world.model.choose(RecordMode.CAMERA)
        assertEquals(RecorderCommand.Open(Facing.FRONT), commands.last())
    }

    @Test
    fun aScreenRecordingStartedOutsideCapTakesOverFromTheCamera() {
        val world = world()
        world.ready()

        world.model.screenChanged(ScreenRecordingState.Recording(startedAt = 0))

        assertEquals(RecordMode.SCREEN, world.model.mode)
        assertEquals(RecorderCommand.Close, commands.last())
    }

    @Test
    fun theModeCanChangeWhileTheScreenCountdownIsCancelling() {
        val world = world()
        world.ready()
        world.model.choose(RecordMode.SCREEN)
        world.model.screenChanged(ScreenRecordingState.Counting(recordingAt = 3_000))

        world.model.choose(RecordMode.CAMERA)

        assertEquals(RecordMode.CAMERA, world.model.mode)
        assertEquals(RecorderCommand.Open(Facing.FRONT), commands.last())
    }

    @Test
    fun aLateDisconnectAfterSwitchingToScreenDoesNotOfferCameraRetry() {
        val world = world()
        world.model.prepare(cameraGranted = true, microphoneGranted = true)
        world.model.choose(RecordMode.SCREEN)
        world.model.cameraInterrupted()

        assertEquals(RecordMode.SCREEN, world.model.mode)
        assertEquals(RecordPhase.Preparing, world.model.phase)
        assertEquals(listOf(RecorderCommand.Open(Facing.FRONT), RecorderCommand.Close), commands)
    }

    @Test
    fun inScreenModeTheCameraStaysClosedWhenTheRecorderReturns() {
        val world = world()
        world.ready()
        world.model.choose(RecordMode.SCREEN)
        world.model.pause()
        world.model.prepare(cameraGranted = true, microphoneGranted = true)

        assertEquals(1, commands.count { it == RecorderCommand.Open(Facing.FRONT) })
        world.model.cameraRunning(Facing.FRONT)
        assertEquals(RecordPhase.Preparing, world.model.phase)
    }

    @Test
    fun theScreenMicrophoneFollowsThePermissionAndCanBeTurnedOff() {
        val world = world()
        world.model.prepare(cameraGranted = true, microphoneGranted = false)
        world.model.choose(RecordMode.SCREEN)
        assertTrue(world.model.screenMicrophone)

        world.model.pause()
        world.model.prepare(cameraGranted = true, microphoneGranted = true)
        assertTrue(world.model.screenMicrophone)
        world.model.toggleScreenMicrophone()
        assertFalse(world.model.screenMicrophone)
        world.model.pause()
        world.model.prepare(cameraGranted = true, microphoneGranted = true)
        assertFalse(world.model.screenMicrophone)
    }

    @Test
    fun recordingsAreTitledWithTheirDate() {
        assertEquals(
            "Cap Recording ",
            RecordModel.title(LocalDateTime.of(2026, 12, 1, 9, 30)).take(14),
        )
    }

    @Test
    fun theTimerShowsMinutesAndSecondsThenHours() {
        assertEquals("0:00", recordingClock(0))
        assertEquals("4:59", recordingClock(299))
        assertEquals("5:00", recordingClock(300))
        assertEquals("1:00:05", recordingClock(3_605))
    }
}
