package so.cap.mobile

import android.Manifest
import android.app.Notification
import android.app.NotificationManager
import android.content.ContentUris
import android.content.Intent
import android.hardware.display.DisplayManager
import android.media.MediaMetadataRetriever
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.os.ParcelFileDescriptor
import android.provider.MediaStore
import android.view.Display
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsOff
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isEnabled
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.ViewModelProvider
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import androidx.test.espresso.Espresso
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import androidx.test.uiautomator.By
import androidx.test.uiautomator.UiDevice
import androidx.test.uiautomator.Until
import java.io.File
import java.util.regex.Pattern
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.MainScope
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeoutOrNull
import org.json.JSONObject
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import so.cap.kit.DeepLink
import so.cap.kit.RecordingJob
import so.cap.kit.RecordingProblem
import so.cap.kit.RecordingTrack
import so.cap.kit.RecordingUploadEvent
import so.cap.kit.RecordingUploads
import so.cap.mobile.app.AppModel
import so.cap.mobile.app.LiveKind
import so.cap.mobile.app.LivePhase
import so.cap.mobile.app.LiveState
import so.cap.mobile.services.ScreenRecordingService
import so.cap.mobile.services.ScreenRecordingState
import so.cap.mobile.services.ScreenRecordingStops

@RunWith(AndroidJUnit4::class)
class ScreenRecordingTest {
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
    fun openScreenMode() {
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
        scenario =
            ActivityScenario.launch(
                Intent(app, MainActivity::class.java)
                    .putExtra(LaunchArguments.API_BASE_URL, relay.origin)
                    .putExtra(
                        LaunchArguments.DEBUG_SESSION,
                        "0f3a5c2e-6b4d-4a7f-9e1c-2d3b4a5c6d7e:user_richie",
                    )
            )
        compose.onNode(hasTestTag("recording-source")).performClick()
        compose.onNode(hasText("Screen") and hasTestTag("source-SCREEN")).performClick()
    }

    @After
    fun signOut() {
        ScreenRecordingService.stop(app)
        runBlocking { ScreenRecordingService.current.first { it == ScreenRecordingState.Idle } }
        scenario.close()
        relay.close()
        app.services.vault.clear()
    }

    @Test
    fun theScreenCountdownHidesCaptureModeChoices() {
        compose.onNode(hasContentDescription("Start recording")).performClick()
        acceptCaptureConsent()
        awaitServiceCountdown()

        compose.onNode(hasText("Camera")).assertDoesNotExist()
        compose.onNode(hasText("Screen")).assertDoesNotExist()
        compose.onNode(hasContentDescription("Cancel")).performClick()
        awaitCountdownCancelled()
    }

    @Test
    fun whatIsTurnedOffOnHomeIsOffInStudioAndFromOutsideCapToo() {
        val cameraOff = app.getString(R.string.recorder_camera_preview_off)
        compose.onNode(hasContentDescription(cameraOff)).performClick()
        compose.onNode(hasContentDescription("Microphone")).performClick()

        val saved = runBlocking {
            withTimeoutOrNull(5_000) {
                app.services.settings.recordingDefaults.first { !it.cameraOn && !it.microphoneOn }
            }
        }
        assertNotNull(saved)
        compose.onNode(hasText("Studio")).performClick()
        compose
            .onNode(hasContentDescription(app.getString(R.string.recorder_camera_preview_on)))
            .assertIsDisplayed()
        compose.onNode(hasContentDescription("Microphone")).assertIsOff()
    }

    @Test
    fun leavingCapDuringTheScreenCountdownStartsScreenRecording() {
        compose.onNode(hasContentDescription("Start recording")).performClick()
        acceptCaptureConsent()
        awaitServiceCountdown()

        scenario.moveToState(Lifecycle.State.CREATED)
        val started = runBlocking {
            withTimeoutOrNull(5_000) {
                ScreenRecordingService.current.first { it is ScreenRecordingState.Recording }
            }
        }
        scenario.moveToState(Lifecycle.State.RESUMED)

        assertNotNull(started)
    }

    @Test
    fun tappingTheShutterDuringTheScreenCountdownCancelsIt() {
        compose.onNode(hasContentDescription("Start recording")).performClick()
        acceptCaptureConsent()
        awaitServiceCountdown()
        awaitCountdownCancelButton()

        compose.onNode(hasContentDescription("Cancel")).performClick()

        val started = runBlocking {
            withTimeoutOrNull(4_000) {
                ScreenRecordingService.current.first { it is ScreenRecordingState.Recording }
            }
        }
        assertNull(started)
    }

    @Test
    fun closingTheRecorderDuringTheScreenCountdownCancelsIt() {
        compose.onNode(hasContentDescription("Start recording")).performClick()
        acceptCaptureConsent()
        awaitServiceCountdown()
        awaitCountdownCancelButton()

        Espresso.pressBack()

        val started = runBlocking {
            withTimeoutOrNull(4_000) {
                ScreenRecordingService.current.first { it is ScreenRecordingState.Recording }
            }
        }
        assertNull(started)
    }

    @Test
    fun aRefusedScreenRecordingGoesOnAndIsKeptPlayable() {
        failAnActiveRecording(screen = true)
    }

    @Test
    fun aRefusedCameraRecordingGoesOnAndIsKeptPlayable() {
        compose.onNode(hasTestTag("recording-source")).performClick()
        compose.onNode(hasText("Camera") and hasTestTag("source-CAMERA")).performClick()
        failAnActiveRecording(screen = false)
    }

    @Test
    fun aRecordingWhoseCapWasDeletedIsSavedToThePhoneAndUploadedAsANewCap() {
        relay.createsRecordings = true
        val uploads = app.services.recordingUploads
        val existing = uploads.jobs.map { it.id }.toSet()
        compose.onNode(hasContentDescription("Start recording")).performClick()
        acceptCaptureConsent()
        compose.waitUntil(LONG_MILLIS) {
            uploads.jobs.any { it.id !in existing && (it.recordedDuration ?: 0.0) >= 3.0 }
        }
        relay.deletedCap = relay.createdCap
        ScreenRecordingService.stop(app)
        compose.waitUntil(LONG_MILLIS) {
            compose.onAllNodes(hasTestTag("afterNewCap")).fetchSemanticsNodes().isNotEmpty()
        }
        val job = uploads.jobs.single { it.id !in existing }
        assertEquals(RecordingProblem.CAP_GONE, job.problem)
        compose.onNode(hasTestTag("afterRetry")).assertDoesNotExist()

        compose.onNode(hasTestTag("afterSave")).performScrollTo().performClick()
        compose.waitUntil(WAIT_MILLIS) {
            compose.onAllNodes(hasText("Saved to phone")).fetchSemanticsNodes().isNotEmpty()
        }
        val movies = MediaStore.Video.Media.getContentUri(MediaStore.VOLUME_EXTERNAL_PRIMARY)
        val video =
            checkNotNull(
                    app.contentResolver
                        .query(
                            movies,
                            arrayOf(MediaStore.Video.Media._ID),
                            "${MediaStore.Video.Media.OWNER_PACKAGE_NAME} = ?",
                            arrayOf(app.packageName),
                            "${MediaStore.Video.Media._ID} DESC",
                        )
                        ?.use { if (it.moveToFirst()) it.getLong(0) else null }
                )
                .let { ContentUris.withAppendedId(movies, it) }
        try {
            val retriever = MediaMetadataRetriever().apply { setDataSource(app, video) }
            fun read(key: Int) = retriever.extractMetadata(key)
            val seconds =
                checkNotNull(read(MediaMetadataRetriever.METADATA_KEY_DURATION)).toLong() / 1_000.0
            assertEquals(checkNotNull(job.durationSeconds), seconds, 0.3)
            assertEquals(
                if (job.segments.any { it.track == RecordingTrack.AUDIO }) "yes" else null,
                read(MediaMetadataRetriever.METADATA_KEY_HAS_AUDIO),
            )
            assertNotNull(
                "its last moment can be watched",
                retriever.getFrameAtTime(
                    ((seconds - 0.1) * 1_000_000).toLong(),
                    MediaMetadataRetriever.OPTION_CLOSEST,
                ),
            )
            retriever.release()
        } finally {
            app.contentResolver.delete(video, null, null)
        }

        relay.createdCap = "cap_again"
        compose.onNode(hasTestTag("afterNewCap")).performClick()
        compose.waitUntil(LONG_MILLIS) {
            compose.onAllNodes(live).fetchSemanticsNodes().isNotEmpty()
        }
        assertEquals("cap_again", app.services.recordingCoordinator.afterItem()?.capId)
        assertNull(uploads.job(job.id))
        val sent = JSONObject(runBlocking { relay.completed.await() })
        assertEquals(
            job.segments.count { it.track == RecordingTrack.VIDEO && !it.isInitialization },
            sent.getJSONArray("videoSegments").length(),
        )
    }

    private fun stopOnceRefused(jobId: String) {
        val uploads = app.services.recordingUploads
        compose.waitUntil(WAIT_MILLIS) { uploads.job(jobId)?.phase == RecordingJob.Phase.FAILED }
        val before = uploads.job(jobId)?.recordedDuration ?: 0.0
        compose.waitUntil(WAIT_MILLIS) {
            (uploads.job(jobId)?.recordedDuration ?: 0.0) >= before + 1.0
        }
        assertTrue(RecordingUploads.isActive(jobId))
        compose.onNode(hasContentDescription("Stop recording")).performClick()
        compose.waitUntil(WAIT_MILLIS) { !RecordingUploads.isActive(jobId) }
    }

    private fun failAnActiveRecording(screen: Boolean) {
        val uploads = app.services.recordingUploads
        val existing = uploads.jobs.map { it.id }.toSet()
        val hold = FixtureRelay.Hold()
        relay.recordingHold = hold
        relay.refusesRecordings = true
        val jobId =
            try {
                compose.waitUntil(WAIT_MILLIS) {
                    compose
                        .onAllNodes(hasContentDescription("Start recording") and isEnabled())
                        .fetchSemanticsNodes()
                        .isNotEmpty()
                }
                compose.onNode(hasContentDescription("Start recording")).performClick()
                if (screen) acceptCaptureConsent()
                compose.waitUntil(WAIT_MILLIS) {
                    hold.isHolding &&
                        uploads.jobs.any {
                            it.id !in existing && (it.recordedDuration ?: 0.0) >= 1.0
                        }
                }
                uploads.jobs.single { it.id !in existing }.id
            } finally {
                hold.release()
            }
        stopOnceRefused(jobId)
        val job = checkNotNull(uploads.job(jobId))
        assertTrue(checkNotNull(job.durationSeconds) >= 1.0)
        compose.waitUntil(WAIT_MILLIS) {
            app.services.recordingCoordinator.afterItem()?.jobId == jobId
        }
        val clip = File.createTempFile("failed-recording", ".mp4", app.cacheDir)
        try {
            clip.outputStream().use { output ->
                val video = job.segments.filter { it.track == RecordingTrack.VIDEO }
                for (segment in video.sortedBy { it.index }) {
                    File(uploads.directory(jobId), segment.fileName).inputStream().use {
                        it.copyTo(output)
                    }
                }
            }
            MediaMetadataRetriever().use {
                it.setDataSource(clip.path)
                assertNotNull(it.getFrameAtTime(0))
            }
        } finally {
            clip.delete()
        }
    }

    @Test
    fun aScreenRecordingUsesItsFolderButTheNextRootRecordingDoesNot() {
        relay.createsRecordings = true
        val create = "POST /api/mobile/recordings"
        fun record(): JSONObject {
            compose.onNode(hasTestTag("recording-source")).performClick()
            compose.onNode(hasText("Screen") and hasTestTag("source-SCREEN")).performClick()
            compose.onNode(hasContentDescription("Start recording")).performClick()
            acceptCaptureConsent()
            compose.waitUntil(WAIT_MILLIS) { relay.bodies.containsKey(create) }
            return JSONObject(relay.bodies.getValue(create))
        }

        compose.onNode(hasContentDescription("Open the library")).performClick()
        compose.onNode(hasContentDescription("Launch folder, 4 Caps")).performClick()
        compose.onNode(hasContentDescription("Add")).performClick()
        compose.onNode(hasText("Record")).performClick()

        assertEquals("folder_launch", record().optString("folderId"))
        compose.waitUntil(WAIT_MILLIS) {
            app.services.recordingUploads.jobs.any {
                RecordingUploads.isActive(it.id) &&
                    (it.recordedDuration ?: 0.0) >= ScreenRecordingStops.MINIMUM_SECONDS
            }
        }
        ScreenRecordingService.stop(app)
        compose.waitUntil(WAIT_MILLIS) {
            compose.onAllNodes(hasTestTag("afterClose")).fetchSemanticsNodes().isNotEmpty()
        }
        compose.onNode(hasTestTag("afterClose")).performClick()
        compose.onNode(hasContentDescription("Open the library")).performClick()
        compose.onNode(hasContentDescription("Launch folder, 4 Caps")).assertIsDisplayed()
        scenario.onActivity { it.onBackPressedDispatcher.onBackPressed() }
        relay.bodies.remove(create)

        assertFalse(record().has("folderId"))
    }

    @Test
    fun theShutterStillStopsAPausedScreenRecordingAfterRecreation() {
        relay.createsRecordings = true
        compose.onNode(hasContentDescription("Start recording")).performClick()
        acceptCaptureConsent()
        compose.waitUntil(WAIT_MILLIS) {
            ScreenRecordingService.current.value is ScreenRecordingState.Recording
        }
        compose.onNode(hasContentDescription("Pause recording")).performClick()
        compose.waitUntil(WAIT_MILLIS) {
            (ScreenRecordingService.current.value as? ScreenRecordingState.Recording)?.paused ==
                true
        }

        scenario.recreate()
        compose.waitUntil(WAIT_MILLIS) {
            compose
                .onAllNodes(hasContentDescription("Resume recording"))
                .fetchSemanticsNodes()
                .isNotEmpty()
        }
        compose.onNode(hasContentDescription("Camera preview")).assertDoesNotExist()
        compose.onNode(hasContentDescription("Stop recording")).performClick()

        compose.waitUntil(WAIT_MILLIS) {
            ScreenRecordingService.current.value == ScreenRecordingState.Idle
        }
    }

    @Test
    fun stoppingFromTheNotificationEndsTheRecordingAndHandsOverItsLink() {
        relay.createsRecordings = true
        compose.onNode(hasContentDescription("Start recording")).performClick()
        acceptCaptureConsent()
        runBlocking {
            ScreenRecordingService.current.first { it is ScreenRecordingState.Recording }
        }
        device.pressHome()
        device.openNotification()
        assertNotNull(device.wait(Until.findObject(By.text(RECORDING)), WAIT_MILLIS))
        if (!device.hasObject(By.text(STOP))) {
            device
                .findObject(By.res(NOTIFICATION_ROW).hasDescendant(By.text(RECORDING)))
                ?.findObject(By.res(EXPAND_BUTTON))
                ?.click()
        }
        val stop = device.wait(Until.findObject(By.text(STOP)), WAIT_MILLIS)
        assertNotNull(stop)
        stop.click()
        runBlocking { ScreenRecordingService.current.first { it == ScreenRecordingState.Idle } }

        assertNotNull(device.wait(Until.findObject(By.text(LINK_READY)), WAIT_MILLIS))
        device.pressHome()
    }

    @Test
    fun tappingTheNotificationOpensCapAndTheRecordingGoesOn() {
        relay.createsRecordings = true
        compose.onNode(hasContentDescription("Start recording")).performClick()
        acceptCaptureConsent()
        runBlocking {
            ScreenRecordingService.current.first { it is ScreenRecordingState.Recording }
        }
        device.pressHome()
        device.openNotification()
        val notification = device.wait(Until.findObject(By.text(RECORDING)), WAIT_MILLIS)
        assertNotNull(notification)
        notification.click()

        assertTrue(device.wait(Until.hasObject(By.pkg(app.packageName).depth(0)), WAIT_MILLIS))
        compose.waitUntil(WAIT_MILLIS) {
            compose.onAllNodes(hasContentDescription("Stop recording")).fetchSemanticsNodes().any()
        }
        assertTrue(ScreenRecordingService.current.value is ScreenRecordingState.Recording)
    }

    @Test
    fun stopOnTheNotificationIsInReachWhileOtherCapNotificationsShow() {
        val others = listOf("other-1", "other-2", "other-3")
        for (tag in others) {
            app.services.notifications.post(
                tag,
                app.services.notifications.upload(
                    tag,
                    LiveKind.Video,
                    LiveState(LivePhase.Done),
                    stale = false,
                ),
            )
        }
        try {
            relay.createsRecordings = true
            compose.onNode(hasContentDescription("Start recording")).performClick()
            acceptCaptureConsent()
            runBlocking {
                ScreenRecordingService.current.first { it is ScreenRecordingState.Recording }
            }
            device.pressHome()
            device.openNotification()
            assertNotNull(device.wait(Until.findObject(By.text(RECORDING)), WAIT_MILLIS))
            val stop = device.wait(Until.findObject(By.text(STOP)), WAIT_MILLIS)
            assertNotNull(stop)
            stop.click()

            assertNotNull(
                runBlocking {
                    withTimeoutOrNull(WAIT_MILLIS) {
                        ScreenRecordingService.current.first { it == ScreenRecordingState.Idle }
                    }
                }
            )
        } finally {
            others.forEach(app.services.notifications::cancel)
        }
    }

    @Test
    fun theStopLinkFromAnotherAppDoesNotStopTheRecording() {
        relay.createsRecordings = true
        compose.onNode(hasContentDescription("Start recording")).performClick()
        acceptCaptureConsent()
        runBlocking {
            ScreenRecordingService.current.first { it is ScreenRecordingState.Recording }
        }

        shell(
            "am start -W -a android.intent.action.VIEW -d ${DeepLink.STOP_SCREEN_RECORDING_URL} " +
                "-n ${app.packageName}/${MainActivity::class.java.name}"
        )
        val stopped = runBlocking {
            withTimeoutOrNull(WAIT_MILLIS) {
                ScreenRecordingService.current.first { it !is ScreenRecordingState.Recording }
            }
        }

        assertNull(stopped)
    }

    @Test
    fun signingOutDuringARecordingStopsItAndRemovesItsFiles() {
        relay.createsRecordings = true
        compose.onNode(hasContentDescription("Start recording")).performClick()
        acceptCaptureConsent()
        runBlocking {
            ScreenRecordingService.current.first { it is ScreenRecordingState.Recording }
        }

        runBlocking { app.services.removeLocalData() }

        assertEquals(ScreenRecordingState.Idle, ScreenRecordingService.current.value)
        assertFalse(app.packageName in shell("dumpsys media_projection"))
        assertEquals(
            emptyList<String>(),
            app.services.recordingUploads.root.list().orEmpty().toList(),
        )
    }

    @Test
    fun signingOutFromCapDuringARecordingStopsItBeforeRemovingItsFiles() {
        relay.createsRecordings = true
        compose.onNode(hasContentDescription("Start recording")).performClick()
        acceptCaptureConsent()
        runBlocking {
            ScreenRecordingService.current.first { it is ScreenRecordingState.Recording }
        }
        var signOut: Job? = null
        scenario.onActivity { signOut = ViewModelProvider(it)[AppModel::class.java].signOut() }

        runBlocking { checkNotNull(signOut).join() }

        assertEquals(ScreenRecordingState.Idle, ScreenRecordingService.current.value)
        assertFalse(app.packageName in shell("dumpsys media_projection"))
        assertEquals(
            emptyList<String>(),
            app.services.recordingUploads.root.list().orEmpty().toList(),
        )
    }

    @Test
    fun stoppingAnInstantRecordingOpensTheAfterScreenUntilTheLinkIsReady() {
        relay.createsRecordings = true
        val existingJobs = app.services.recordingUploads.jobs.map { it.id }.toSet()
        compose.onNode(hasContentDescription("Start recording")).performClick()
        acceptCaptureConsent()
        runBlocking {
            ScreenRecordingService.current.first { it is ScreenRecordingState.Recording }
        }
        compose.waitUntil(WAIT_MILLIS) {
            app.services.recordingUploads.jobs
                .firstOrNull { it.id !in existingJobs }
                ?.recordedDuration
                ?.let { it >= ScreenRecordingStops.MINIMUM_SECONDS } == true
        }

        ScreenRecordingService.stop(app)
        runBlocking {
            ScreenRecordingService.current.first { it == ScreenRecordingState.Idle }
        }

        compose.waitUntil(WAIT_MILLIS) {
            compose
                .onAllNodes(hasText("Uploading", substring = true))
                .fetchSemanticsNodes()
                .isNotEmpty() || compose.onAllNodes(live).fetchSemanticsNodes().isNotEmpty()
        }
        compose.waitUntil(WAIT_MILLIS) {
            compose.onAllNodes(live).fetchSemanticsNodes().isNotEmpty()
        }
        compose.onNode(hasText("cap.so/s/cap_rec")).assertIsDisplayed()
        compose.onNode(hasContentDescription("Record another")).assertIsDisplayed()
        compose.onNode(hasContentDescription("Open Cap")).assertIsDisplayed()
        compose.onNode(hasContentDescription("Rename")).assertIsDisplayed()

        compose.onNode(hasContentDescription("Close")).performClick()
        compose.waitUntil(WAIT_MILLIS) {
            compose.onAllNodes(live).fetchSemanticsNodes().isEmpty()
        }
    }

    @Test
    fun aFailedUploadOnTheAfterScreenOffersAnHonestRetry() {
        relay.createsRecordings = true
        relay.refusesCompletion = true
        val existingJobs = app.services.recordingUploads.jobs.map { it.id }.toSet()
        compose.onNode(hasContentDescription("Start recording")).performClick()
        acceptCaptureConsent()
        runBlocking {
            ScreenRecordingService.current.first { it is ScreenRecordingState.Recording }
        }
        compose.waitUntil(WAIT_MILLIS) {
            app.services.recordingUploads.jobs
                .firstOrNull { it.id !in existingJobs }
                ?.recordedDuration
                ?.let { it >= ScreenRecordingStops.MINIMUM_SECONDS } == true
        }

        ScreenRecordingService.stop(app)
        runBlocking {
            ScreenRecordingService.current.first { it == ScreenRecordingState.Idle }
        }

        compose.waitUntil(WAIT_MILLIS * 4) {
            compose.onAllNodes(hasText("Not uploaded")).fetchSemanticsNodes().isNotEmpty()
        }
        compose.onNode(hasText("Try again")).assertIsDisplayed()

        relay.refusesCompletion = false
        compose.onNode(hasText("Try again")).performClick()

        compose.waitUntil(WAIT_MILLIS) {
            compose.onAllNodes(live).fetchSemanticsNodes().isNotEmpty()
        }
    }

    private fun shell(command: String): String =
        ParcelFileDescriptor.AutoCloseInputStream(
                InstrumentationRegistry.getInstrumentation()
                    .uiAutomation
                    .executeShellCommand(command)
            )
            .use { it.readBytes().decodeToString() }

    @Test
    fun aRecordingWhoseCapCannotBeCreatedIsKeptAndSaysWhyOnceItHasEnded() {
        relay.refusesRecordings = true
        val uploads = app.services.recordingUploads
        val existing = uploads.jobs.map { it.id }.toSet()
        compose.onNode(hasContentDescription("Start recording")).performClick()
        acceptCaptureConsent()
        compose.waitUntil(WAIT_MILLIS) { uploads.jobs.any { it.id !in existing } }
        val notifications = app.getSystemService(NotificationManager::class.java)
        compose.waitUntil(WAIT_MILLIS) {
            notifications.activeNotifications.any {
                it.notification.extras.getCharSequence(Notification.EXTRA_TEXT)?.toString() ==
                    KEPT_HERE
            }
        }
        stopOnceRefused(uploads.jobs.single { it.id !in existing }.id)
        device.openNotification()
        val failure = device.wait(Until.findObject(By.text(NOT_TAKEN)), WAIT_MILLIS)
        device.pressHome()

        assertNotNull(failure)
        assertTrue("POST /api/mobile/recordings" in relay.requests)
    }

    @Test
    fun aRecordingStillSavesWhenTheDisplayChangesAndMemoryIsCollectedWhileItStops() {
        assumeTrue(Build.VERSION.SDK_INT >= Build.VERSION_CODES.R)
        assumeTrue(TALL_CUTOUT in shell("cmd overlay list android"))
        relay.createsRecordings = true
        val existingJobs = app.services.recordingUploads.jobs.map { it.id }.toSet()
        compose.onNode(hasContentDescription("Start recording")).performClick()
        acceptCaptureConsent()
        runBlocking {
            ScreenRecordingService.current.first { it is ScreenRecordingState.Recording }
        }
        compose.waitUntil(WAIT_MILLIS) {
            app.services.recordingUploads.jobs
                .firstOrNull { it.id !in existingJobs }
                ?.recordedDuration
                ?.let { it >= ScreenRecordingStops.MINIMUM_SECONDS } == true
        }
        val jobId =
            checkNotNull(
                app.services.recordingUploads.jobs.firstOrNull { it.id !in existingJobs }?.id
            )
        val uploadEvents = Channel<RecordingUploadEvent>(Channel.UNLIMITED)
        val collectingEvents =
            MainScope().launch {
                app.services.recordingUploads.events.collect { uploadEvents.send(it) }
            }
        val displays = app.getSystemService(DisplayManager::class.java)
        val cutout = CompletableDeferred<Unit>()
        val listener =
            object : DisplayManager.DisplayListener {
                override fun onDisplayAdded(displayId: Int) = Unit

                override fun onDisplayRemoved(displayId: Int) = Unit

                override fun onDisplayChanged(displayId: Int) {
                    if (displays.getDisplay(Display.DEFAULT_DISPLAY).cutout != null) {
                        cutout.complete(Unit)
                    }
                }
            }
        displays.registerDisplayListener(listener, Handler(Looper.getMainLooper()))
        shell("cmd overlay enable $TALL_CUTOUT")
        try {
            assertNotNull(runBlocking { withTimeoutOrNull(WAIT_MILLIS) { cutout.await() } })
            displays.unregisterDisplayListener(listener)

            shell("cmd overlay disable $TALL_CUTOUT")
            ScreenRecordingService.stop(app)
            val idle = runBlocking {
                ScreenRecordingService.current.first {
                    it == ScreenRecordingState.Saving || it == ScreenRecordingState.Idle
                }
                val collecting =
                    launch(Dispatchers.Default) {
                        while (isActive) {
                            Runtime.getRuntime().gc()
                            System.runFinalization()
                        }
                    }
                withTimeoutOrNull(WAIT_MILLIS) {
                        ScreenRecordingService.current.first { it == ScreenRecordingState.Idle }
                    }
                    .also { collecting.cancel() }
            }

            assertNotNull(idle)
            val saved = runBlocking {
                withTimeoutOrNull(WAIT_MILLIS) {
                    for (event in uploadEvents) {
                        when (event) {
                            is RecordingUploadEvent.Completed ->
                                if (event.job.id == jobId) return@withTimeoutOrNull event.job
                            is RecordingUploadEvent.Discarded ->
                                if (event.jobId == jobId) return@withTimeoutOrNull null
                            is RecordingUploadEvent.Failed ->
                                if (event.job.id == jobId) return@withTimeoutOrNull null
                            else -> Unit
                        }
                    }
                    null
                }
            }
            assertNotNull(saved)
            assertTrue((saved?.durationSeconds ?: 0.0) > 0.0)
        } finally {
            collectingEvents.cancel()
            displays.unregisterDisplayListener(listener)
            shell("cmd overlay disable $TALL_CUTOUT")
        }
    }

    private val live = hasText("Live.", substring = true)

    private fun awaitServiceCountdown() {
        assertNotNull(
            runBlocking {
                withTimeoutOrNull(2_000) {
                    ScreenRecordingService.current.first { it is ScreenRecordingState.Counting }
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
        const val LONG_MILLIS = 30_000L
        const val CHOICE_MILLIS = 3_000L
        const val TALL_CUTOUT = "com.android.internal.display.cutout.emulation.tall"
        val LINK_READY: Pattern = Pattern.compile("Link copied|Ready to share")
        const val RECORDING = "Recording your screen"
        const val NOTIFICATION_ROW = "com.android.systemui:id/expandableNotificationRow"
        const val EXPAND_BUTTON = "android:id/expand_button"
        const val KEPT_HERE = "Cap couldn't take the upload. It's kept on this phone."
        const val NOT_TAKEN = "Cap couldn't take the upload. The recording is still here."
        val STOP: Pattern = Pattern.compile("Stop", Pattern.CASE_INSENSITIVE)
        val SINGLE_APP: Pattern =
            Pattern.compile("A single app|Share one app", Pattern.CASE_INSENSITIVE)
        val ENTIRE_SCREEN: Pattern =
            Pattern.compile("(Share )?(Entire|Full) screen", Pattern.CASE_INSENSITIVE)
        val START: Pattern =
            Pattern.compile("Start( now| recording)?|Share screen", Pattern.CASE_INSENSITIVE)
    }
}
