package so.cap.mobile

import android.Manifest
import android.app.Activity
import android.app.Notification
import android.app.NotificationManager
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.media.projection.MediaProjection
import android.media.projection.MediaProjectionManager
import android.os.Build
import android.os.ParcelFileDescriptor
import android.os.StatFs
import androidx.compose.runtime.snapshotFlow
import androidx.media3.common.MediaItem
import androidx.media3.common.PlaybackException
import androidx.media3.common.Player
import androidx.media3.exoplayer.ExoPlayer
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import androidx.test.uiautomator.By
import androidx.test.uiautomator.UiDevice
import androidx.test.uiautomator.Until
import java.util.concurrent.CompletableFuture
import java.util.concurrent.TimeUnit
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.cancelAndJoin
import kotlinx.coroutines.channels.awaitClose
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.callbackFlow
import kotlinx.coroutines.flow.filterIsInstance
import kotlinx.coroutines.flow.filterNotNull
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import so.cap.kit.RecordedSegment
import so.cap.kit.RecordingCut
import so.cap.kit.RecordingJob
import so.cap.kit.RecordingSpace
import so.cap.kit.RecordingUploadEvent
import so.cap.kit.RecordingUploads
import so.cap.mobile.app.RecentStatus
import so.cap.mobile.services.AppStatusBar
import so.cap.mobile.services.EndedRecording
import so.cap.mobile.services.LiveRecording
import so.cap.mobile.services.LiveRecordings
import so.cap.mobile.services.MicrophoneStatus
import so.cap.mobile.services.RecordingBlocker
import so.cap.mobile.services.RecordingEnd
import so.cap.mobile.services.RecordingKind
import so.cap.mobile.services.RecordingLink
import so.cap.mobile.services.RecordingReadiness
import so.cap.mobile.services.RecordingStage
import so.cap.mobile.services.ScreenCaptureConsent
import so.cap.mobile.services.ScreenRecordingService
import so.cap.mobile.services.ScreenRecordingState
import so.cap.mobile.services.SharedScreen
import so.cap.mobile.services.StudioRecordingService
import so.cap.mobile.services.StudioRecordingState
import so.cap.mobile.services.message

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
        app.services.studioProjects.removeAll()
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

    // Android clears caches to make room when a phone fills up, so whatever it frees is filled
    // again.
    private fun onAFullPhone(test: () -> Unit) = runBlocking {
        val filling =
            launch(Dispatchers.IO) {
                var filled = 0L
                while (true) {
                    val free = StatFs(app.noBackupFilesDir.path).availableBytes
                    val spare = free - RecordingSpace.RESERVE_BYTES / 2
                    if (spare > 0) {
                        filled += spare
                        shell("fallocate -l $filled $FILLER")
                    }
                    delay(1_000)
                }
            }
        try {
            test()
        } finally {
            filling.cancelAndJoin()
            shell("rm -f $FILLER")
        }
    }

    private fun consent(): Intent {
        val answer = CompletableFuture<Intent?>()
        scenario.onActivity { activity ->
            activity.activityResultRegistry
                .register("recording-engine-test", ScreenCaptureConsent(), answer::complete)
                .launch(SharedScreen.WHOLE)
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

    private fun startStudio(countdownSeconds: Int = 0, oneApp: Boolean = false) =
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
            oneApp = oneApp,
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
            snapshotFlow { live.transfer }.first { it.uploadedBytes > A_FRAGMENT }
        }
        within { snapshotFlow { live.rolling }.first { it } }
        assertTrue(live.elapsedMillis() > 0)
        assertTrue(checkNotNull(live.space).seconds > 0)

        ScreenRecordingService.togglePause(app)
        within { live.reaches(RecordingStage.PAUSED) }
        val paused = live.elapsedMillis()
        ScreenRecordingService.toggleMicrophone(app)
        within {
            snapshotFlow { live.microphone }.first { it == MicrophoneStatus.MUTED }
        }
        assertEquals(paused, live.elapsedMillis())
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
    fun aRecordingMadeWithNoNetworkWaitsAndPlaysFromThisPhone() {
        relay.close()
        startInstant()
        val live = within { LiveRecordings.current.filterNotNull().first() }
        within { snapshotFlow { live.transfer.recordedBytes }.first { it > A_FRAGMENT } }
        ScreenRecordingService.stop(app)

        val outgoing = app.services.outgoing
        val waiting = within {
            snapshotFlow { outgoing.items.lastOrNull() }.first { it?.isWaiting == true }
        }
        checkNotNull(waiting)
        assertNull(waiting.capId)
        val film = within { outgoing.film(waiting.id) }
        checkNotNull(film)
        val played = CompletableFuture<Long>()
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        lateinit var player: ExoPlayer
        instrumentation.runOnMainSync {
            player = ExoPlayer.Builder(app).build()
            player.addListener(
                object : Player.Listener {
                    override fun onPlaybackStateChanged(state: Int) {
                        if (state == Player.STATE_ENDED) played.complete(player.duration)
                    }

                    override fun onPlayerError(error: PlaybackException) {
                        played.completeExceptionally(error)
                    }
                }
            )
            player.setMediaItem(MediaItem.fromUri(film.uri))
            player.prepare()
            player.play()
        }
        try {
            val length = played.get(WAIT_SECONDS, TimeUnit.SECONDS)
            assertEquals(checkNotNull(waiting.durationSeconds) * 1_000, length.toDouble(), 500.0)
        } finally {
            instrumentation.runOnMainSync { player.release() }
            runBlocking { app.services.discardUnfinishedRecordings() }
        }
    }

    @Test
    fun turningTheScreenOffKeepsAStudioRecordingAndSaysWhy() {
        startStudio()
        val live = within { LiveRecordings.current.filterNotNull().first() }
        assertEquals(RecordingLink.StaysOnPhone, live.link)
        within { live.reaches(RecordingStage.RECORDING) }
        within { snapshotFlow { live.transfer.recordedBytes }.first { it > A_FRAGMENT } }
        try {
            shell("input keyevent KEYCODE_SLEEP")
            val ended = within { LiveRecordings.ended.filterNotNull().first() }
            assertEquals(RecordingEnd.PHONE_LOCKED, ended.end)
            assertTrue(ended.kept)
        } finally {
            shell("input keyevent KEYCODE_WAKEUP")
            shell("wm dismiss-keyguard")
        }
        val project = app.services.studioProjects.all().single()
        assertTrue(project.recording.duration >= 1.0)
        StudioRecordingService.opened(project.id)
    }

    @Test
    fun aMicrophoneTakenAwayIsReportedAndComesBackByItself() {
        startStudio()
        val live = within { LiveRecordings.current.filterNotNull().first() }
        within { live.reaches(RecordingStage.RECORDING) }
        assertEquals(MicrophoneStatus.ON, live.microphone)
        try {
            shell("cmd sensor_privacy enable 0 microphone")
            within {
                snapshotFlow { live.microphone }
                    .first { it == MicrophoneStatus.TAKEN_BY_ANOTHER_APP }
            }
            val before = live.transfer.recordedBytes
            within {
                snapshotFlow { live.transfer.recordedBytes }.first { it > before + A_FRAGMENT }
            }
        } finally {
            shell("cmd sensor_privacy disable 0 microphone")
        }
        within { snapshotFlow { live.microphone }.first { it == MicrophoneStatus.ON } }
        StudioRecordingService.stop(app)
        val ended = within { LiveRecordings.ended.filterNotNull().first() }
        assertEquals(EndedRecording(RecordingKind.STUDIO, RecordingEnd.STOPPED, true), ended)
        app.services.studioProjects.all().forEach { StudioRecordingService.opened(it.id) }
    }

    @Test
    fun aPhoneThatFillsUpKeepsTheRecordingAndRefusesTheNext() {
        startStudio()
        val live = within { LiveRecordings.current.filterNotNull().first() }
        within { live.reaches(RecordingStage.RECORDING) }
        within { snapshotFlow { live.transfer.recordedBytes }.first { it > A_FRAGMENT } }
        onAFullPhone {
            val ended = within { LiveRecordings.ended.filterNotNull().first() }
            assertEquals(EndedRecording(RecordingKind.STUDIO, RecordingEnd.NO_SPACE, true), ended)
            startStudio()
            within { LiveRecordings.blocked.first { it == RecordingBlocker.NO_SPACE } }
        }
        val project = app.services.studioProjects.all().single()
        assertTrue(project.recording.duration >= 1.0)
        StudioRecordingService.opened(project.id)
    }

    @Test
    fun aFullPhoneEndsAnInstantRecordingAndOneNoticeSaysWhy() {
        startInstant()
        val live = within { LiveRecordings.current.filterNotNull().first() }
        within { live.reaches(RecordingStage.RECORDING) }
        within { snapshotFlow { live.transfer.recordedBytes }.first { it > A_FRAGMENT } }
        val device = UiDevice.getInstance(InstrumentationRegistry.getInstrumentation())
        device.pressHome()
        onAFullPhone {
            val ended = within { LiveRecordings.ended.filterNotNull().first() }
            assertEquals(EndedRecording(RecordingKind.INSTANT, RecordingEnd.NO_SPACE, true), ended)
            within { relay.completed.await() }
        }
        val coordinator = app.services.recordingCoordinator
        val item = within {
            snapshotFlow { coordinator.afterItem()?.takeIf { it.cut != null } }
                .filterNotNull()
                .first()
        }
        assertEquals(RecordingCut.NO_SPACE, item.cut)
        val seconds = checkNotNull(item.durationSeconds)
        assertTrue(seconds >= 1.0)
        val reason = RecordingCut.NO_SPACE.message(app.resources, seconds)
        device.openNotification()
        try {
            assertTrue(device.wait(Until.hasObject(By.text(reason)), WAIT_SECONDS * 1_000))
            val notices =
                app.getSystemService(NotificationManager::class.java)
                    .activeNotifications
                    .map { it.notification }
                    .filter { it.flags and Notification.FLAG_GROUP_SUMMARY == 0 }
            assertEquals(
                listOf(reason),
                notices.map { it.extras.getCharSequence(Notification.EXTRA_BIG_TEXT).toString() },
            )
        } finally {
            device.pressBack()
        }
    }

    @Test
    fun aRecordingCapRefusesGoesOnAndIsKeptOnThePhone() {
        relay.refusesRecordings = true
        startInstant()
        val live = within { LiveRecordings.current.filterNotNull().first() }
        within { live.reaches(RecordingStage.RECORDING) }
        within { snapshotFlow { live.link }.first { it == RecordingLink.StaysOnPhone } }
        val before = live.transfer.recordedBytes
        within { snapshotFlow { live.transfer.recordedBytes }.first { it > before + A_FRAGMENT } }
        ScreenRecordingService.stop(app)

        val ended = within { LiveRecordings.ended.filterNotNull().first() }
        assertEquals(EndedRecording(RecordingKind.INSTANT, RecordingEnd.STOPPED, true), ended)
        val coordinator = app.services.recordingCoordinator
        val item = within { snapshotFlow { coordinator.afterItem() }.filterNotNull().first() }
        assertTrue(item.status is RecentStatus.Failed)
        assertTrue(item.rescue.save)
        assertTrue(checkNotNull(item.durationSeconds) >= 1.0)
    }

    @Test
    fun onlyARecordingOfTheWholeScreenHasCapInItsPicture() {
        for (oneApp in listOf(false, true)) {
            startStudio(oneApp = oneApp)
            val live = within { LiveRecordings.current.filterNotNull().first() }
            within { live.reaches(RecordingStage.RECORDING) }
            within { snapshotFlow { live.transfer.recordedBytes }.first { it > A_FRAGMENT } }
            StudioRecordingService.stop(app)
            within { StudioRecordingService.current.first { it is StudioRecordingState.Saved } }

            val project = app.services.studioProjects.all().single()
            assertEquals(oneApp, project.recording.cap.screens.isEmpty())
            StudioRecordingService.opened(project.id)
            app.services.studioProjects.delete(project.id)
            within { StudioRecordingService.current.first { it == StudioRecordingState.Idle } }
            within { LiveRecordings.current.first { it == null } }
        }
    }

    @Test
    fun aScreenTakenAwayKeepsWhatWasRecorded() {
        startStudio()
        val live = within { LiveRecordings.current.filterNotNull().first() }
        within { live.reaches(RecordingStage.RECORDING) }
        within { snapshotFlow { live.transfer.recordedBytes }.first { it > A_FRAGMENT } }
        val other = takeTheScreen()
        try {
            val ended = within { LiveRecordings.ended.filterNotNull().first() }
            assertEquals(
                EndedRecording(RecordingKind.STUDIO, RecordingEnd.CAPTURE_REVOKED, true),
                ended,
            )
        } finally {
            other.stop()
        }
        val project = app.services.studioProjects.all().single()
        assertTrue(project.recording.duration >= 1.0)
        StudioRecordingService.opened(project.id)
    }

    @Test
    fun aScreenTakenAwayDuringTheCountdownLeavesNothingBehind() {
        startStudio(countdownSeconds = 10)
        val live = within { LiveRecordings.current.filterNotNull().first() }
        within { StudioRecordingService.current.first { it is StudioRecordingState.Counting } }
        assertEquals(RecordingStage.COUNTING, live.stage)
        val other = takeTheScreen()
        try {
            within { LiveRecordings.blocked.first { it == RecordingBlocker.CONSENT_LOST } }
            within { StudioRecordingService.current.first { it == StudioRecordingState.Idle } }
        } finally {
            other.stop()
        }
        assertNull(LiveRecordings.current.value)
        within {
            startStudio()
            LiveRecordings.current.filterNotNull().first().reaches(RecordingStage.RECORDING)
        }
        assertEquals(1, app.services.studioProjects.directory("").listFiles().orEmpty().size)
    }

    // A test can't outlive its own process, so what a kill leaves on the phone is copied from under
    // a recording that is still running, and opened as Cap does the next time.
    @Test
    fun anInstantRecordingCapWasKilledInSendsWhatWasLeftTheNextTime() {
        startInstant()
        val live = within { LiveRecordings.current.filterNotNull().first() }
        within { snapshotFlow { live.transfer.uploadedBytes }.first { it > A_FRAGMENT } }
        val offline = FixtureRelay.Hold()
        relay.pieceHold = offline
        val running = app.services.recordingUploads
        val id = running.jobs.single().id
        within {
            running.transfer(id).first { it.recordedBytes > it.uploadedBytes && offline.arrived }
        }
        val left = app.cacheDir.resolve("killed").apply { deleteRecursively() }
        val folder = running.directory(id)
        // The list of pieces first: a piece is always on the phone before it is on the list. A
        // list still being written is gone a moment later, and Cap never reads one.
        fun files() = folder.listFiles().orEmpty().filter { it.extension != "tmp" }
        val list = files().filter { it.extension == "json" }
        for (file in list + (files() - list.toSet())) {
            file.copyTo(left.resolve("$id/${file.name}"), overwrite = true)
        }
        runBlocking { ScreenRecordingService.discard(app) }
        relay.stored.clear()
        relay.pieceHold = null

        val next = CoroutineScope(SupervisorJob() + Dispatchers.IO)
        try {
            val services = app.services
            val reopened =
                RecordingUploads(
                    left,
                    services.api,
                    services.uploads,
                    { services.vault.credentials?.userId },
                    next,
                )
            val cut = reopened.jobs.single()
            assertEquals(RecordingJob.Phase.RECORDING, cut.phase)
            val (sent, unsent) =
                cut.segments.partition { it.state == RecordedSegment.State.UPLOADED }
            assertTrue(sent.isNotEmpty() && unsent.isNotEmpty())

            reopened.recoverInterrupted()
            val told = checkNotNull(reopened.job(id))
            assertEquals(RecordingCut.CAP_CLOSED, told.cut)
            assertEquals(cut.capId, told.capId)
            assertTrue(checkNotNull(told.durationSeconds) > 0)
            within {
                reopened.resumeAll()
                reopened.awaitNoUnfinishedJobs()
            }
            val done = within {
                reopened.feed.filterIsInstance<RecordingUploadEvent.Completed>().first()
            }
            assertEquals(RecordingCut.CAP_CLOSED, done.job.cut)
            assertEquals(unsent.map { it.subpath }.toSet(), relay.stored.keys.toSet())
            for (piece in unsent) {
                assertEquals(piece.bytes, relay.stored.getValue(piece.subpath).size.toLong())
            }
            assertTrue(relay.completed.isCompleted)
        } finally {
            next.cancel()
            offline.release()
            left.deleteRecursively()
        }
    }

    // Android lets one app share the screen at a time, so a second share ends the first the way
    // the status bar's own stop button does.
    private fun takeTheScreen(): MediaProjection {
        val consent = consent()
        return checkNotNull(
            app.getSystemService(MediaProjectionManager::class.java)
                .getMediaProjection(Activity.RESULT_OK, consent)
        )
    }

    @Test
    fun aRecordingFolderThatIsGoneStillHasThePhonesSpace() {
        val root = app.noBackupFilesDir
        val gone = root.resolve("recordings/gone/deeper")
        assertFalse(gone.exists())
        val forecast = RecordingReadiness.forecast(RecordingKind.INSTANT)
        val there = RecordingReadiness.spaceLeft(root, forecast)
        val space = RecordingReadiness.spaceLeft(gone, forecast)
        assertTrue(space.seconds > 0)
        assertEquals(there.bytes.toDouble(), space.bytes.toDouble(), A_LITTLE_SPACE)
    }

    @Test
    fun aFolderDeletedMidRecordingDoesNotStopTheSpaceCheck() {
        startStudio()
        val live = within { LiveRecordings.current.filterNotNull().first() }
        within { live.reaches(RecordingStage.RECORDING) }
        val before = within { snapshotFlow { live.space }.filterNotNull().first() }
        assertTrue(
            app.services.studioProjects.directory("").listFiles()!!.single().deleteRecursively()
        )
        within { snapshotFlow { live.space }.first { it !== before } }
        within { StudioRecordingService.discard(app) }
        assertNull(LiveRecordings.current.value)
    }

    @Test
    fun doNotDisturbIsOnOnlyWhileRecordingAndOnlyWhenAskedFor() {
        shell("cmd notification set_dnd off")
        startStudio()
        val loud = within { LiveRecordings.current.filterNotNull().first() }
        within { loud.reaches(RecordingStage.RECORDING) }
        assertFalse(loud.quieted)
        within { StudioRecordingService.discard(app) }

        shell("cmd notification allow_dnd ${app.packageName}")
        try {
            app.services.settings.setQuietWhileRecording(true)
            within { app.services.settings.quietWhileRecording.first { it } }
            assertEquals(NotificationManager.INTERRUPTION_FILTER_ALL, filter())
            startStudio(countdownSeconds = 1)
            val quiet = within { LiveRecordings.current.filterNotNull().first() }
            within { snapshotFlow { quiet.quieted }.first { it } }
            awaitFilter(NotificationManager.INTERRUPTION_FILTER_PRIORITY)
            within { StudioRecordingService.discard(app) }
            awaitFilter(NotificationManager.INTERRUPTION_FILTER_ALL)
        } finally {
            shell("cmd notification disallow_dnd ${app.packageName}")
        }
    }

    @Test
    fun doNotDisturbThePersonTurnedOnThemselvesOutlivesTheRecording() {
        shell("cmd notification allow_dnd ${app.packageName}")
        try {
            app.services.settings.setQuietWhileRecording(true)
            within { app.services.settings.quietWhileRecording.first { it } }
            startStudio()
            val live = within { LiveRecordings.current.filterNotNull().first() }
            within { snapshotFlow { live.quieted }.first { it } }
            shell("cmd notification set_dnd alarms")
            awaitFilter(NotificationManager.INTERRUPTION_FILTER_ALARMS)
            within { StudioRecordingService.discard(app) }
            runBlocking { app.quietRecording.settle() }
            assertEquals(NotificationManager.INTERRUPTION_FILTER_ALARMS, filter())
        } finally {
            shell("cmd notification set_dnd off")
            shell("cmd notification disallow_dnd ${app.packageName}")
        }
    }

    private fun filter() =
        app.getSystemService(NotificationManager::class.java).currentInterruptionFilter

    private fun awaitFilter(expected: Int) = within {
        callbackFlow {
            val changes =
                object : BroadcastReceiver() {
                    override fun onReceive(context: Context, intent: Intent) {
                        trySend(filter())
                    }
                }
            app.registerReceiver(
                changes,
                IntentFilter(NotificationManager.ACTION_INTERRUPTION_FILTER_CHANGED),
            )
            send(filter())
            awaitClose { app.unregisterReceiver(changes) }
        }
            .first { it == expected }
    }

    private companion object {
        const val WAIT_SECONDS = 60L
        const val A_FRAGMENT = 4_000L
        const val A_LITTLE_SPACE = 64.0 * 1024 * 1024
        const val FILLER = "/data/local/tmp/cap-filler"
    }
}
