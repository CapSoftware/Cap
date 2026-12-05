package so.cap.mobile

import android.Manifest
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Intent
import android.hardware.display.DisplayManager
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.os.ParcelFileDescriptor
import android.view.Display
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isSelectable
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.compose.ui.test.performClick
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.ViewModelProvider
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import androidx.test.uiautomator.By
import androidx.test.uiautomator.UiDevice
import androidx.test.uiautomator.Until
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
import so.cap.kit.RecordingUploadEvent
import so.cap.mobile.app.AppModel
import so.cap.mobile.app.LiveKind
import so.cap.mobile.app.LivePhase
import so.cap.mobile.app.LiveState
import so.cap.mobile.services.ScreenRecordingService
import so.cap.mobile.services.ScreenRecordingState
import so.cap.mobile.services.ScreenRecordingStops

@RunWith(AndroidJUnit4::class)
class ScreenRecordingTest {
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
        compose.onNode(hasText("Record") and isSelectable()).performClick()
        compose.onNode(hasText("Screen")).performClick()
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

        compose.onNode(hasContentDescription("Close")).performClick()
        compose.onNode(hasContentDescription("Close")).performClick()

        val started = runBlocking {
            withTimeoutOrNull(4_000) {
                ScreenRecordingService.current.first { it is ScreenRecordingState.Recording }
            }
        }
        assertNull(started)
    }

    @Test
    fun stoppingFromTheNotificationEndsTheRecordingAndSaysItIsSaved() {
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

        assertNotNull(device.wait(Until.findObject(By.text(SAVED)), WAIT_MILLIS))
        device.pressHome()
    }

    @Test
    fun tappingTheNotificationStopsTheRecordingAndOpensCap() {
        relay.createsRecordings = true
        compose.onNode(hasContentDescription("Start recording")).performClick()
        acceptCaptureConsent()
        runBlocking {
            ScreenRecordingService.current.first { it is ScreenRecordingState.Recording }
        }
        val privateStop =
            PendingIntent.getActivity(
                app,
                0,
                Intent().setClassName(app, MainActivity.STOP_SCREEN_RECORDING),
                PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_NO_CREATE,
            )
        assertNotNull(privateStop)
        assertTrue(
            app.getSystemService(NotificationManager::class.java).activeNotifications.any {
                it.notification.contentIntent == privateStop
            }
        )
        device.pressHome()
        device.openNotification()
        val notification = device.wait(Until.findObject(By.text(RECORDING)), WAIT_MILLIS)
        assertNotNull(notification)
        notification.click()
        runBlocking { ScreenRecordingService.current.first { it == ScreenRecordingState.Idle } }

        assertTrue(device.wait(Until.hasObject(By.pkg(app.packageName).depth(0)), WAIT_MILLIS))
    }

    @Test
    fun tappingTheNotificationStopsTheRecordingWhileOtherCapNotificationsShow() {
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
            val notification = device.wait(Until.findObject(By.text(RECORDING)), WAIT_MILLIS)
            assertNotNull(notification)
            notification.click()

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
                .isNotEmpty() ||
                compose.onAllNodes(hasText("Ready")).fetchSemanticsNodes().isNotEmpty()
        }
        compose.waitUntil(WAIT_MILLIS) {
            compose.onAllNodes(hasText("Ready")).fetchSemanticsNodes().isNotEmpty()
        }
        compose.onNode(hasText("Ready. Anyone with the link can watch.")).assertIsDisplayed()
        compose.onNode(hasText("cap.so/s/cap_rec")).assertIsDisplayed()
        compose.onNode(hasContentDescription("Record another")).assertIsDisplayed()
        compose.onNode(hasContentDescription("Open Cap")).assertIsDisplayed()
        compose.onNode(hasContentDescription("Rename")).assertIsDisplayed()

        compose.onNode(hasContentDescription("Close")).performClick()
        compose.waitUntil(WAIT_MILLIS) {
            compose.onAllNodes(hasText("Ready")).fetchSemanticsNodes().isEmpty()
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
            compose.onAllNodes(hasText("Upload failed")).fetchSemanticsNodes().isNotEmpty()
        }
        compose.onNode(hasText("Try again")).assertIsDisplayed()

        relay.refusesCompletion = false
        compose.onNode(hasText("Try again")).performClick()

        compose.waitUntil(WAIT_MILLIS) {
            compose.onAllNodes(hasText("Ready")).fetchSemanticsNodes().isNotEmpty()
        }
        compose.onNode(hasText("Ready. Anyone with the link can watch.")).assertIsDisplayed()
    }

    private fun shell(command: String): String =
        ParcelFileDescriptor.AutoCloseInputStream(
                InstrumentationRegistry.getInstrumentation()
                    .uiAutomation
                    .executeShellCommand(command)
            )
            .use { it.readBytes().decodeToString() }

    @Test
    fun aRecordingWhoseCapCannotBeCreatedStopsAndSaysWhy() {
        relay.refusesRecordings = true
        compose.onNode(hasContentDescription("Start recording")).performClick()
        acceptCaptureConsent()
        device.openNotification()
        val failure = device.wait(Until.findObject(By.text(NOT_FOUND)), WAIT_MILLIS)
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
        const val CHOICE_MILLIS = 3_000L
        const val TALL_CUTOUT = "com.android.internal.display.cutout.emulation.tall"
        const val SAVED = "Your recording is saved"
        const val RECORDING = "Recording your screen"
        const val NOTIFICATION_ROW = "com.android.systemui:id/expandableNotificationRow"
        const val EXPAND_BUTTON = "android:id/expand_button"
        const val NOT_FOUND = "This couldn't be found. It may have been deleted or moved."
        val STOP: Pattern = Pattern.compile("Stop", Pattern.CASE_INSENSITIVE)
        val SINGLE_APP: Pattern =
            Pattern.compile("A single app|Share one app", Pattern.CASE_INSENSITIVE)
        val ENTIRE_SCREEN: Pattern =
            Pattern.compile("(Share )?(Entire|Full) screen", Pattern.CASE_INSENSITIVE)
        val START: Pattern =
            Pattern.compile("Start( now| recording)?|Share screen", Pattern.CASE_INSENSITIVE)
    }
}
