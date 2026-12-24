package so.cap.mobile

import android.Manifest
import android.app.Notification
import android.app.NotificationManager
import android.content.Intent
import android.content.pm.ServiceInfo
import android.graphics.Bitmap
import android.graphics.Color
import android.graphics.Point
import android.graphics.Rect
import android.hardware.camera2.CameraCharacteristics
import android.hardware.camera2.CameraDevice
import android.hardware.camera2.CameraManager
import android.hardware.display.DisplayManager
import android.media.Image
import android.media.MediaCodec
import android.media.MediaCodecInfo
import android.media.MediaCodecList
import android.media.MediaExtractor
import android.media.MediaFormat
import android.os.Build
import android.os.Handler
import android.os.HandlerThread
import android.os.ParcelFileDescriptor
import android.os.SystemClock
import android.provider.Settings
import android.view.Choreographer
import android.view.InputDevice
import android.view.MotionEvent
import android.view.WindowInsets
import android.view.WindowManager
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.compose.ui.test.performClick
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.filters.SdkSuppress
import androidx.test.platform.app.InstrumentationRegistry
import androidx.test.uiautomator.By
import androidx.test.uiautomator.UiDevice
import androidx.test.uiautomator.Until
import java.io.File
import java.util.regex.Pattern
import kotlin.math.abs
import kotlin.math.roundToInt
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.cancel
import kotlinx.coroutines.flow.filterIsInstance
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeout
import org.json.JSONObject
import org.junit.After
import org.junit.AfterClass
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Assume.assumeTrue
import org.junit.Before
import org.junit.BeforeClass
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import so.cap.kit.BubbleLayout
import so.cap.kit.BubbleSpot
import so.cap.kit.DockSpot
import so.cap.kit.InkChoice
import so.cap.kit.OverlayArea
import so.cap.kit.OverlayBounds
import so.cap.kit.OverlaySide
import so.cap.media.CameraCapture
import so.cap.media.TrackFile
import so.cap.mobile.services.BubbleCamera
import so.cap.mobile.services.LiveRecording
import so.cap.mobile.services.RecorderStartActivity
import so.cap.mobile.services.RecordingKind
import so.cap.mobile.services.RecordingOverlay
import so.cap.mobile.services.RecordingStage
import so.cap.mobile.services.ScreenRecordingService
import so.cap.mobile.services.ScreenRecordingState
import so.cap.mobile.services.StudioRecordingService
import so.cap.mobile.services.StudioRecordingState
import so.cap.mobile.services.TimedRecordingState
import so.cap.mobile.services.overlay.OverlayFloor

@RunWith(AndroidJUnit4::class)
class OverlayTest {
    @get:Rule(order = FreshAppState.OUTERMOST) val fresh = FreshAppState()
    @get:Rule val compose = createEmptyComposeRule()

    private val instrumentation = InstrumentationRegistry.getInstrumentation()
    private val app = ApplicationProvider.getApplicationContext<DebugCapApplication>()
    private val device = UiDevice.getInstance(instrumentation)
    private val relay =
        FixtureRelay(
            InstrumentationRegistry.getArguments().getString("capFixtureUrl")
                ?: "http://localhost:4310"
        )
    private lateinit var scenario: ActivityScenario<MainActivity>

    @Before
    fun openRecorder() {
        val automation = instrumentation.uiAutomation
        automation.grantRuntimePermission(app.packageName, Manifest.permission.CAMERA)
        automation.grantRuntimePermission(app.packageName, Manifest.permission.RECORD_AUDIO)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            automation.grantRuntimePermission(
                app.packageName,
                Manifest.permission.POST_NOTIFICATIONS,
            )
        }
        app.services.capture.setOverlayDeclined(false)
        waitFor {
            app.services.capture.setBubble(BubbleSpot.DEFAULT)
            app.services.capture.setDock(DockSpot.DEFAULT)
            app.services.capture.setInk(InkChoice())
            app.services.capture.overlayDeclined.first { !it }
        }
        relay.createsRecordings = true
        app.services.studioProjects.removeAll()
        app.overlayFoldMillis = null
    }

    @After
    fun close() {
        try {
            ScreenRecordingService.stop(app)
            StudioRecordingService.stop(app)
            waitFor {
                ScreenRecordingService.current.first { it == ScreenRecordingState.Idle }
                StudioRecordingService.current.first {
                    it == StudioRecordingState.Idle || it is StudioRecordingState.Saved
                }
            }
            (StudioRecordingService.current.value as? StudioRecordingState.Saved)?.let {
                StudioRecordingService.opened(it.projectId)
            }
        } finally {
            overlay(allowed = true)
            app.services.capture.setMode("INSTANT")
            app.services.studioProjects.removeAll()
            if (::scenario.isInitialized) scenario.close()
            app.overlayFoldMillis = AUTO_HIDE_MILLIS
            relay.close()
            app.services.vault.clear()
        }
    }

    @Test
    fun anInstantRecordingFloatsTheCameraBubbleAndControlsOverOtherApps() {
        overlay(allowed = true)
        app.overlayFoldMillis = AUTO_HIDE_MILLIS
        startInstant()
        device.pressHome()

        val bubble = device.wait(Until.findObject(By.desc(BUBBLE)), WAIT_MILLIS)
        assertNotNull(bubble)
        await { controlsAreTuckedAway() }
        app.overlayFoldMillis = null
        openControls()
        app.overlayFoldMillis = AUTO_HIDE_MILLIS
        tap("Mute the microphone")
        assertTrue(device.wait(Until.gone(By.desc(PAUSE)), WAIT_MILLIS))
        assertNotNull(device.findObject(By.desc(BUBBLE)))
        await { controlsAreTuckedAway() }
        app.overlayFoldMillis = null
        openControls()
        assertNotNull(device.wait(Until.findObject(By.desc(PAUSE)), WAIT_MILLIS))
        assertNotNull(device.findObject(By.desc(STOP)))
        save("overlay-instant")
    }

    @Test
    fun theInstantRecordingCarriesTheBubbleInItsFrames() {
        overlay(allowed = true)
        startInstant()
        device.pressHome()
        val bubble = device.wait(Until.findObject(By.desc(BUBBLE)), WAIT_MILLIS)
        assertNotNull(bubble)
        val bounds = bubble.visibleBounds
        await { relay.stored.containsKey("segments/video/segment_004.m4s") }

        val joined = File(app.cacheDir, "overlay-instant.mp4")
        joined.outputStream().use { out ->
            out.write(relay.stored.getValue("segments/video/init.mp4"))
            out.write(relay.stored.getValue("segments/video/segment_004.m4s"))
        }
        val frame = frame(joined)
        File(app.cacheDir, "frame-instant-${Build.VERSION.SDK_INT}.png").outputStream().use {
            frame.compress(Bitmap.CompressFormat.PNG, 100, it)
        }
        val scale = frame.width.toFloat() / device.displayWidth
        val ring =
            frame.getPixel(
                ((bounds.left + RING_INSET * app.resources.displayMetrics.density) * scale).toInt(),
                (bounds.centerY() * scale).toInt(),
            )
        assertTrue(Color.red(ring) > 180 && Color.green(ring) > 180 && Color.blue(ring) > 180)
    }

    @Test
    fun thePillPausesResumesAndStopsTheRecordingAndThePauseIsLeftOut() {
        overlay(allowed = true)
        startInstant()
        val started = waitFor {
            ScreenRecordingService.current
                .filterIsInstance<ScreenRecordingState.Recording>()
                .first()
        }
            .startedAt
        device.pressHome()

        openControls()
        app.overlayFoldMillis = AUTO_HIDE_MILLIS
        tap(PAUSE)
        waitFor {
            ScreenRecordingService.current.first {
                it is ScreenRecordingState.Recording && it.paused
            }
        }
        assertTrue(device.wait(Until.gone(By.desc(RESUME)), WAIT_MILLIS))
        app.overlayFoldMillis = null
        resume()
        val resumed = waitFor {
            ScreenRecordingService.current
                .filterIsInstance<ScreenRecordingState.Recording>()
                .first {
                    !it.paused
                }
        }
        val paused = resumed.startedAt - started
        tap(STOP)
        waitFor { ScreenRecordingService.current.first { it == ScreenRecordingState.Idle } }
        val total = System.currentTimeMillis() - started

        assertNull(device.findObject(By.desc(BUBBLE)))
        val completion = JSONObject(waitFor { relay.completed.await() })
        val recorded = completion.getDouble("durationSeconds")
        assertTrue("paused $paused ms", paused >= AUTO_HIDE_MILLIS)
        assertTrue("recorded $recorded s", recorded > 0.5)
        assertTrue(
            "recorded $recorded s of $total ms with $paused ms paused",
            recorded * 1000 < total - paused + SLACK_MILLIS,
        )
    }

    @Test
    fun aStudioRecordingFloatsOnlyTheControlsAndFoldsThemIntoAnEdgeHandle() {
        overlay(allowed = true)
        app.overlayFoldMillis = AUTO_HIDE_MILLIS
        startStudio()
        device.pressHome()

        val handle = device.wait(Until.findObject(By.desc(HANDLE)), WAIT_MILLIS)
        assertNotNull(handle)
        assertNull(device.findObject(By.desc(PAUSE)))
        assertNull(device.findObject(By.desc(BUBBLE)))
        save("overlay-studio-handle")
        app.overlayFoldMillis = null
        handle.click()
        assertNotNull(device.wait(Until.findObject(By.desc(PAUSE)), WAIT_MILLIS))
        assertNull(device.findObject(By.desc(HANDLE)))
        save("overlay-studio-pill")
        val screen = app.services.studioProjects.screen(studioRecording())
        repeat(3) { awaitMore(screen) }
        val copy = screen.copyTo(File(app.cacheDir, "overlay-studio.mp4"), overwrite = true)
        val frame = frame(copy, at = TrackFile.finish(copy).videoSeconds)
        File(app.cacheDir, "frame-studio-${Build.VERSION.SDK_INT}.png").outputStream().use {
            frame.compress(Bitmap.CompressFormat.PNG, 100, it)
        }
    }

    @Test
    fun aPausedStudioRecordingLeavesThePauseOutOfItsProject() {
        overlay(allowed = true)
        startStudio()
        val started = waitFor {
            StudioRecordingService.current
                .filterIsInstance<StudioRecordingState.Recording>()
                .first()
        }
            .startedAt
        device.pressHome()

        openControls()
        app.overlayFoldMillis = AUTO_HIDE_MILLIS
        tap(PAUSE)
        waitFor {
            StudioRecordingService.current.first {
                it is StudioRecordingState.Recording && it.paused
            }
        }
        assertNotNull(device.wait(Until.findObject(By.desc(HANDLE)), WAIT_MILLIS))
        app.overlayFoldMillis = null
        resume()
        val resumed = waitFor {
            StudioRecordingService.current
                .filterIsInstance<StudioRecordingState.Recording>()
                .first {
                    !it.paused
                }
        }
        val paused = resumed.startedAt - started
        val stop = tap(STOP)
        val saved = waitFor {
            StudioRecordingService.current.first { it is StudioRecordingState.Saved }
                as StudioRecordingState.Saved
        }
        val total = System.currentTimeMillis() - started

        val project = app.services.studioProjects.load(saved.projectId)
        assertNotNull(project)
        val recorded = project!!.recording.duration
        val cap = project.recording.cap
        assertEquals(0.0, cap.screens.first().start, 0.0)
        assertTrue("${cap.screens} in $recorded s", cap.screens.first().end < recorded)
        val card = cap.controls.last { it.open }
        assertEquals(card.start, checkNotNull(project.recording.closing), 0.0)
        assertTrue(
            "$card",
            stop.x.toDouble() / device.displayWidth in card.area.left..card.area.right,
        )
        assertTrue(
            "$card",
            stop.y.toDouble() / device.displayHeight in card.area.top..card.area.bottom,
        )
        assertTrue("paused $paused ms", paused >= AUTO_HIDE_MILLIS)
        assertTrue("recorded $recorded s", recorded > 0.5)
        assertTrue(
            "recorded $recorded s of $total ms with $paused ms paused",
            recorded * 1000 < total - paused + SLACK_MILLIS,
        )
        assertNotNull(project.recording.camera)
    }

    @Test
    fun theStudioScreenAndCameraTracksCutTheSamePauses() {
        overlay(allowed = true)
        startStudio()
        device.pressHome()

        val recordingTo = app.services.studioProjects.screen(studioRecording())
        repeat(3) { pause ->
            awaitMore(recordingTo)
            tap(PAUSE)
            waitFor {
                StudioRecordingService.current.first {
                    it is StudioRecordingState.Recording && it.paused
                }
            }
            if (pause < 2) {
                resume()
                waitFor {
                    StudioRecordingService.current.first {
                        it is StudioRecordingState.Recording && !it.paused
                    }
                }
            }
        }
        tap(STOP)
        val saved = waitFor {
            StudioRecordingService.current.first { it is StudioRecordingState.Saved }
                as StudioRecordingState.Saved
        }

        val projects = app.services.studioProjects
        val recording = checkNotNull(projects.load(saved.projectId)).recording
        val offset = recording.cameraOffset
        val screen = recording.duration
        val camera = trackDuration(projects.camera(saved.projectId))
        val drift = screen - offset - camera
        val measured = "screen $screen s, camera $camera s, offset $offset s, drift $drift s"
        File(app.cacheDir, "studio-pauses-${Build.VERSION.SDK_INT}.txt").writeText(measured)
        assertTrue(measured, abs(drift) < PAUSE_DRIFT_SECONDS)
    }

    @Test
    fun draggingTheControlsKeepsPauseResumeAndStopReachable() {
        overlay(allowed = true)
        startInstant()
        device.pressHome()
        val handle = device.wait(Until.findObject(By.desc(HANDLE)), WAIT_MILLIS)
        assertNotNull(handle)
        val before = handle.visibleBounds
        handle.drag(Point(device.displayWidth / 2, 0), DRAG_SPEED)
        val moved =
            checkNotNull(
                device.wait({ frame(CONTROLS_WINDOW)?.takeUnless { it.isEmpty } }, WAIT_MILLIS)
            )
        assertTrue(moved.top < before.top)
        assertTrue(moved.top >= 0)
        val bubble = checkNotNull(device.findObject(By.desc(BUBBLE)))
        assertFalse(Rect.intersects(moved, bubble.visibleBounds))
        openControls()
        val pause = checkNotNull(device.findObject(By.desc(PAUSE))).visibleBounds
        val stop = checkNotNull(device.findObject(By.desc(STOP))).visibleBounds
        save("controls-live")

        tap(PAUSE)
        val resume = device.wait(Until.findObject(By.desc(RESUME)), WAIT_MILLIS)
        assertNotNull(resume)
        assertEquals(pause, resume.visibleBounds)
        assertEquals(stop, device.findObject(By.desc(STOP)).visibleBounds)
        save("controls-paused")
        resume()
        tap(STOP)
        waitFor { ScreenRecordingService.current.first { it == ScreenRecordingState.Idle } }
        assertTrue(device.wait(Until.gone(By.desc(BUBBLE)), WAIT_MILLIS))
    }

    @Test
    fun theCountdownStandsOverOtherAppsFromItsFirstSecondAndCanBeCancelled() {
        overlay(allowed = true)
        app.services.settings.setRecordingCountdownSeconds(10)
        openRecorderScreen()
        device.pressHome()

        startFromTheTile()

        val starts = STARTS_IN
        assertNotNull(device.wait(Until.findObject(By.text(starts)), WAIT_MILLIS))
        assertTrue(ScreenRecordingService.current.value is ScreenRecordingState.Counting)
        save("overlay-countdown")
        device.findObject(By.desc("Cancel")).click()

        assertTrue(device.wait(Until.gone(By.text(starts)), WAIT_MILLIS))
        waitFor { ScreenRecordingService.current.first { it == ScreenRecordingState.Idle } }
        assertNull(device.findObject(By.desc(HANDLE)))

        startFromTheTile()
        assertNotNull(device.wait(Until.findObject(By.text(starts)), WAIT_MILLIS))
        waitFor {
            ScreenRecordingService.current.first { it is ScreenRecordingState.Recording }
        }
        assertTrue(device.wait(Until.gone(By.text(starts)), WAIT_MILLIS))
        assertNotNull(device.wait(Until.findObject(By.desc(BUBBLE)), WAIT_MILLIS))
        openControls()
    }

    @Test
    fun noPictureOfAStudioRecordingShowsTheCountdownHoweverLateItGoes() {
        val countdown = countDownOverABluePage("STUDIO")
        LateFrames().start()
        waitFor {
            StudioRecordingService.current.first { it is StudioRecordingState.Recording }
        }
        val screen = app.services.studioProjects.screen(studioRecording())
        repeat(3) { awaitMore(screen) }
        val copy = screen.copyTo(File(app.cacheDir, "overlay-start.mp4"), overwrite = true)
        TrackFile.finish(copy)
        assertCountdownIsNotIn(copy, countdown)
    }

    @Test
    fun noPictureOfAnInstantRecordingShowsTheCountdownHoweverLateItGoes() {
        val countdown = countDownOverABluePage("INSTANT")
        LateFrames().start()
        val first = "segments/video/segment_001.m4s"
        await { relay.stored.containsKey(first) }
        val joined = File(app.cacheDir, "overlay-start.mp4")
        joined.outputStream().use { out ->
            out.write(relay.stored.getValue("segments/video/init.mp4"))
            out.write(relay.stored.getValue(first))
        }
        assertCountdownIsNotIn(joined, countdown)
    }

    @Test
    fun aRecordingStillStartsWhenTheCountdownIsOutOfSight() {
        countDownOverABluePage("INSTANT")
        // Android hides everything that floats while this page is open.
        startsUnder("-a ${Settings.ACTION_MANAGE_OVERLAY_PERMISSION} -d package:${app.packageName}")

        device.pressHome()
        startFromTheTile()
        assertNotNull(device.wait(Until.findObject(By.text(STARTS_IN)), WAIT_MILLIS))
        startsUnder("-n ${app.packageName}/${MainActivity::class.java.name}")
    }

    private fun startsUnder(page: String) {
        shell("am start -W $page")
        waitFor {
            ScreenRecordingService.current.first { it is ScreenRecordingState.Recording }
        }
        ScreenRecordingService.stop(app)
        waitFor { ScreenRecordingService.current.first { it == ScreenRecordingState.Idle } }
    }

    @Test
    fun capsOwnRecordingScreenIsTheOnlyDialWhileItIsInFront() {
        overlay(allowed = true)
        startInstant()
        assertNotNull(device.wait(Until.findObject(By.desc(BUBBLE)), WAIT_MILLIS))
        compose.waitUntil(WAIT_MILLIS) { !device.hasObject(By.desc(HANDLE)) }

        device.pressHome()
        openControls()
        tap(DRAW)
        assertNotNull(device.wait(Until.findObject(By.desc(DRAW_DONE)), WAIT_MILLIS))
        shell("am start -W -n ${app.packageName}/${MainActivity::class.java.name}")

        compose.waitUntil(WAIT_MILLIS) { !device.hasObject(By.desc(DRAW_DONE)) }
        compose.waitUntil(WAIT_MILLIS) { !device.hasObject(By.desc(HANDLE)) }
        await { window(INK_WINDOW)?.contains("NOT_TOUCHABLE") == true }
        assertNotNull(device.findObject(By.desc(BUBBLE)))

        device.pressHome()
        assertNotNull(device.wait(Until.findObject(By.desc(HANDLE)), WAIT_MILLIS))
    }

    @Test
    fun theCountdownStandsOverCapItselfOnceAskedSoCapCanLeave() {
        overlay(allowed = true)
        val live = LiveRecording(RecordingKind.INSTANT)
        live.stage = RecordingStage.COUNTING
        live.recordingAt = System.currentTimeMillis() + 60_000
        var cancelled = false
        val scope = CoroutineScope(Dispatchers.Main + Job())
        val overlay = onMain {
            RecordingOverlay(
                app,
                app.services.capture,
                scope,
                live,
                mutedLevel = { 0f },
                onPauseToggle = {},
                onStop = { cancelled = true },
                onMicrophoneToggle = {},
            )
        }
        val (width, height) = displaySize()
        try {
            onMain {
                OverlayFloor.leave(OverlayBounds(0, 0, width, height / 3))
                assertTrue(overlay.show())
            }
            await { window(CONTROLS_WINDOW) != null }
            assertFalse(device.hasObject(By.desc("Cancel")))

            assertTrue(onMain { overlay.takeOver() })
            assertNotNull(device.findObject(By.desc("Cancel")))

            onMain { OverlayFloor.leave(null) }
            device.waitForIdle()
            tap("Cancel")
            await { cancelled }

            onMain {
                OverlayFloor.leave(OverlayBounds(0, 0, width, height / 3))
                overlay.clear()
            }
            compose.waitUntil(WAIT_MILLIS) { !device.hasObject(By.desc("Cancel")) }
            compose.waitUntil(WAIT_MILLIS) { !device.hasObject(By.desc(HANDLE)) }
        } finally {
            onMain {
                overlay.dismiss()
                OverlayFloor.leave(null)
            }
            scope.cancel()
        }
    }

    @Test
    fun theCameraMakesWayForTheControlsAndGoesBackWhenTheyMoveOn() {
        overlay(allowed = true)
        waitFor { app.services.capture.setDock(DockSpot(OverlaySide.RIGHT, 1.0)) }
        startInstant()
        device.pressHome()
        val handle = device.wait(Until.findObject(By.desc(HANDLE)), WAIT_MILLIS)
        assertNotNull(handle)
        await { bubbleIsClearOf(HANDLE) }
        openControls()
        await { bubbleIsClearOf(STOP, PAUSE, DRAW, CLOSE) }
        tap(DRAW)
        assertNotNull(device.wait(Until.findObject(By.desc(FADES)), WAIT_MILLIS))
        await { bubbleIsClearOf(CLOSE, "Pen", "Blue", FADES, DRAW_DONE) }
        save("overlay-camera-makes-way")
        tap(DRAW_DONE)

        device
            .wait(Until.findObject(By.desc(HANDLE)), WAIT_MILLIS)
            .drag(Point(device.displayWidth / 2, 0), DRAG_SPEED)

        val margin = (12 * app.resources.displayMetrics.density).roundToInt()
        await { frame(BUBBLE_WINDOW)?.right == device.displayWidth - margin }
    }

    @Test
    fun drawingTakesTouchesUntilDoneAndThenTheAppHasThemBack() {
        overlay(allowed = true)
        startInstant()
        device.pressHome()
        openControls()
        assertTrue(checkNotNull(window(INK_WINDOW)).contains("NOT_TOUCHABLE"))

        tap(DRAW)
        assertNotNull(device.wait(Until.findObject(By.desc(DRAW_DONE)), WAIT_MILLIS))
        await { window(INK_WINDOW)?.contains("NOT_TOUCHABLE") == false }
        device.findObject(By.desc(FADES)).click()
        val before = checkNotNull(instrumentation.uiAutomation.takeScreenshot())
        val x = device.displayWidth / 4
        val y = device.displayHeight * 3 / 4
        device.swipe(x, y, device.displayWidth / 2, y, DRAW_STEPS)
        val middle = device.displayWidth * 3 / 8
        await { screenPixel(middle, y) != before.getPixel(middle, y) }
        save("overlay-ink")

        device.findObject(By.desc(DRAW_DONE)).click()
        assertTrue(device.wait(Until.gone(By.desc(DRAW_DONE)), WAIT_MILLIS))
        await { window(INK_WINDOW)?.contains("NOT_TOUCHABLE") == true }
        assertTrue(screenPixel(middle, y) != before.getPixel(middle, y))
        assertTrue(ScreenRecordingService.current.value is ScreenRecordingState.Recording)
    }

    @Test
    fun undoTakesTheLastMarkBackForGood() {
        overlay(allowed = true)
        startInstant()
        device.pressHome()
        openControls()
        tap(DRAW)
        device.wait(Until.findObject(By.desc(FADES)), WAIT_MILLIS).click()
        val x = device.displayWidth / 4
        val y = device.displayHeight * 3 / 4
        val middle = device.displayWidth * 3 / 8
        val before = screenPixel(middle, y)
        device.swipe(x, y, device.displayWidth / 2, y, DRAW_STEPS)
        await { screenPixel(middle, y) != before && controlsAre(DIAL_WIDTH) }

        device.wait(Until.findObject(By.desc("Undo the last mark")), WAIT_MILLIS).click()

        await { screenPixel(middle, y) == before }

        val under = y + device.displayHeight / 16
        val clear = screenPixel(middle, under)
        val down = SystemClock.uptimeMillis()
        touch(MotionEvent.ACTION_DOWN, down, x, under)
        for (step in 1..DRAW_STEPS) {
            val along = x + (device.displayWidth / 2 - x) * step / DRAW_STEPS
            touch(MotionEvent.ACTION_MOVE, down, along, under)
        }
        await { screenPixel(middle, under) != clear }
        assertEquals("the undone mark came back", before, screenPixel(middle, y))
        touch(MotionEvent.ACTION_UP, down, device.displayWidth / 2, under)
        tap(DRAW_DONE)
    }

    @Test
    fun controlsDroppedAtTheBottomHideAndUndoBringsThemBack() {
        overlay(allowed = true)
        startInstant()
        device.pressHome()
        val handle = device.wait(Until.findObject(By.desc(HANDLE)), WAIT_MILLIS)
        assertNotNull(handle)
        val density = app.resources.displayMetrics.density
        val bottom = device.displayHeight - (90 * density).toInt()

        handle.drag(Point(device.displayWidth / 2, bottom), DRAG_SPEED)

        assertTrue(device.wait(Until.gone(By.desc(HANDLE)), WAIT_MILLIS))
        assertTrue(ScreenRecordingService.current.value is ScreenRecordingState.Recording)
        val undo = device.wait(Until.findObject(By.desc("Undo")), WAIT_MILLIS)
        assertNotNull(undo)
        undo.click()
        assertNotNull(device.wait(Until.findObject(By.desc(HANDLE)), WAIT_MILLIS))
    }

    @Test
    fun theCameraAndMicrophoneTurnOffAndOnFromTheControls() {
        overlay(allowed = true)
        startInstant()
        device.pressHome()
        assertNotNull(device.wait(Until.findObject(By.desc(BUBBLE)), WAIT_MILLIS))

        tap("Turn the camera off")
        assertTrue(device.wait(Until.gone(By.desc(BUBBLE)), WAIT_MILLIS))
        await { postedTexts().contains(WITHOUT_CAMERA) }
        tap("Turn the camera on")
        assertNotNull(device.wait(Until.findObject(By.desc(BUBBLE)), WAIT_MILLIS))
        await { postedTexts().contains(WITH_CAMERA) }
        tap("Mute the microphone")
        assertNotNull(device.wait(Until.findObject(By.desc("Unmute the microphone")), WAIT_MILLIS))
    }

    @Test
    fun aTapOnTheBubbleChangesItsShapeAndTheShapeIsKept() {
        overlay(allowed = true)
        startInstant()
        device.pressHome()
        val bubble = device.wait(Until.findObject(By.desc(BUBBLE)), WAIT_MILLIS)
        assertNotNull(bubble)
        assertTrue(waitFor { app.services.capture.bubbleRound() })

        bubble.click()

        await { runBlocking { !app.services.capture.bubbleRound() } }
        save("overlay-bubble-rounded")
    }

    @Test
    @SdkSuppress(minSdkVersion = Build.VERSION_CODES.R)
    fun aDraggedBubbleSnapsToTheNearerEdgeAndIsThereNextTime() {
        overlay(allowed = true)
        startInstant()
        device.pressHome()
        val bubble = device.wait(Until.findObject(By.desc(BUBBLE)), WAIT_MILLIS)
        assertNotNull(bubble)
        val before = bubble.visibleBounds
        assertTrue(before.centerX() > device.displayWidth / 2)

        bubble.drag(Point(device.displayWidth / 3, device.displayHeight / 3), DRAG_SPEED)

        val margin = (12 * app.resources.displayMetrics.density).roundToInt()
        await { runBlocking { app.services.capture.bubble() }.side == OverlaySide.LEFT }
        val resting = restingPlace(waitFor { app.services.capture.bubble() })
        assertEquals(margin, resting.left)
        await { frame(BUBBLE_WINDOW) == resting }
        ScreenRecordingService.stop(app)
        waitFor { ScreenRecordingService.current.first { it == ScreenRecordingState.Idle } }
        scenario.close()

        openRecorderScreen()
        compose.waitUntil(WAIT_MILLIS) {
            compose.onAllNodes(hasTestTag("afterRecordAnother")).fetchSemanticsNodes().isNotEmpty()
        }
        compose.onNode(hasTestTag("afterRecordAnother")).performClick()
        // The start waits for a frame, and waiting on the phone alone never draws one.
        compose.waitForIdle()
        awaitInstant()
        device.pressHome()
        assertNotNull(device.wait(Until.findObject(By.desc(BUBBLE)), WAIT_MILLIS))
        await { frame(BUBBLE_WINDOW) == resting }
    }

    @Test
    fun aShortFlickThrowsTheBubbleToTheFarCorner() {
        overlay(allowed = true)
        startInstant()
        device.pressHome()
        assertNotNull(device.wait(Until.findObject(By.desc(HANDLE)), WAIT_MILLIS))
        val bubble = device.wait(Until.findObject(By.desc(BUBBLE)), WAIT_MILLIS)
        assertNotNull(bubble)
        await { frame(BUBBLE_WINDOW)?.let { it.right > device.displayWidth * 3 / 4 } == true }
        val before = checkNotNull(frame(BUBBLE_WINDOW))
        val fromX = before.centerX()
        val fromY = before.centerY()
        val down = SystemClock.uptimeMillis()

        touch(MotionEvent.ACTION_DOWN, down, fromX, fromY, down)
        for (step in 1..6) {
            touch(
                MotionEvent.ACTION_MOVE,
                down,
                fromX - 40 * step,
                fromY - 70 * step,
                down + 8 * step,
            )
        }
        touch(MotionEvent.ACTION_UP, down, fromX - 240, fromY - 420, down + 50)

        await {
            frame(BUBBLE_WINDOW)?.let {
                it.right < device.displayWidth / 2 && it.bottom < device.displayHeight / 2
            } == true
        }
        val kept = waitFor { app.services.capture.bubble() }
        assertEquals(OverlaySide.LEFT, kept.side)
        assertEquals(0.0, kept.along, 0.0)
    }

    @Test
    fun aBubbleIsLeftWhereTheFingerLiftsEvenIfTheLastMoveNeverCame() {
        overlay(allowed = true)
        startInstant()
        device.pressHome()
        assertNotNull(device.wait(Until.findObject(By.desc(HANDLE)), WAIT_MILLIS))
        val bubble = device.wait(Until.findObject(By.desc(BUBBLE)), WAIT_MILLIS)
        assertNotNull(bubble)
        await { frame(BUBBLE_WINDOW)?.let { it.right > device.displayWidth * 3 / 4 } == true }
        val before = checkNotNull(frame(BUBBLE_WINDOW))
        val fromX = before.centerX()
        val fromY = before.centerY()
        val down = SystemClock.uptimeMillis()

        touch(MotionEvent.ACTION_DOWN, down, fromX, fromY, down)
        touch(MotionEvent.ACTION_MOVE, down, fromX - 60, fromY - 60, down + 20)
        touch(
            MotionEvent.ACTION_UP,
            down,
            device.displayWidth / 5,
            device.displayHeight / 4,
            down + 400,
        )

        await { waitFor { app.services.capture.bubble() }.side == OverlaySide.LEFT }
        assertEquals(0.0, waitFor { app.services.capture.bubble() }.along, 0.0)
    }

    @Test
    fun pinchingTheBubbleResizesItAndTheSizeIsKept() {
        overlay(allowed = true)
        startInstant()
        device.pressHome()
        val bubble = device.wait(Until.findObject(By.desc(BUBBLE)), WAIT_MILLIS)
        assertNotNull(bubble)
        val before = bubble.visibleBounds.width()

        bubble.pinchOpen(1f, 2_000)

        await { (device.findObject(By.desc(BUBBLE))?.visibleBounds?.width() ?: 0) > before }
        val grown = device.findObject(By.desc(BUBBLE)).visibleBounds
        assertEquals(grown.width(), grown.height())
        val kept = waitFor { app.services.capture.bubble() }
        assertEquals(
            grown.width() / app.resources.displayMetrics.density.toDouble(),
            kept.size,
            1.0,
        )
    }

    @Test
    fun turningTheScreenKeepsTheBubbleOnItsEdgeAndInsideTheScreen() {
        overlay(allowed = true)
        startInstant()
        assertNotNull(device.wait(Until.findObject(By.desc(BUBBLE)), WAIT_MILLIS))
        openPlainPage()
        try {
            try {
                device.setOrientationLandscape()
                device.waitForIdle()
                val width = device.displayWidth
                val height = device.displayHeight
                assertTrue(width > height)
                await { frame(BUBBLE_WINDOW)?.let { it.onRightEdgeInside(width, height) } == true }
                assertTrue(window(BUBBLE_WINDOW)!!.contains("isOnScreen=true"))
                save("overlay-landscape")
            } finally {
                device.setOrientationNatural()
            }
            val width = device.displayWidth
            val height = device.displayHeight
            await { frame(BUBBLE_WINDOW)?.let { it.onRightEdgeInside(width, height) } == true }
        } finally {
            leavePlainPage()
        }
    }

    @Test
    fun aDisplaySizeChangeWhileRecordingMovesTheBubbleBackInside() {
        overlay(allowed = true)
        startInstant()
        device.pressHome()
        assertNotNull(device.wait(Until.findObject(By.desc(BUBBLE)), WAIT_MILLIS))
        val width = device.displayWidth
        try {
            shell("wm size ${width}x${width}")
            val folded = device.wait(Until.findObject(By.desc(BUBBLE)), WAIT_MILLIS)!!.visibleBounds
            assertTrue(folded.bottom <= width)
            assertTrue(folded.centerX() > width / 2)
            save("overlay-small-display")
        } finally {
            shell("wm size reset")
        }
    }

    @Test
    fun theCameraKeepsRecordingWhileCapIsInTheBackground() {
        overlay(allowed = true)
        startStudio()
        device.pressHome()
        val camera = app.services.studioProjects.camera(studioRecording())

        repeat(3) { awaitMore(camera) }

        assertTrue(StudioRecordingService.current.value is StudioRecordingState.Recording)
    }

    @Test
    fun withoutThePermissionCapExplainsAndNotNowRecordsAsBefore() {
        overlay(allowed = false)
        openRecorderScreen()
        compose.onNode(hasTestTag("recording-source")).performClick()
        compose.onNode(hasText("Screen") and hasTestTag("source-SCREEN")).performClick()
        compose.onNode(hasText(OFF)).assertExists()
        save("overlay-off-chip")
        compose.onNode(hasContentDescription("Start recording")).performClick()

        compose.onNode(hasText(SHEET_TITLE)).assertExists()
        save("overlay-sheet")
        compose.onNode(hasText("Not now")).performClick()
        compose.onNode(hasText(SHEET_TITLE)).assertDoesNotExist()
        acceptCaptureConsent()
        waitFor {
            ScreenRecordingService.current.first { it is ScreenRecordingState.Recording }
        }
        device.pressHome()

        assertFalse(device.wait(Until.hasObject(By.desc(PAUSE)), ABSENT_MILLIS))
        assertNull(device.findObject(By.desc(BUBBLE)))
        save("overlay-fallback")
        assertTrue(waitFor { app.services.capture.overlayDeclined.first { it } })
    }

    @Test
    fun onceDeclinedARecordingStartsWithoutTheSheet() {
        overlay(allowed = false)
        app.services.capture.setOverlayDeclined(true)
        waitFor { app.services.capture.overlayDeclined.first { it } }
        openRecorderScreen()
        compose.onNode(hasTestTag("recording-source")).performClick()
        compose.onNode(hasText("Screen") and hasTestTag("source-SCREEN")).performClick()
        compose.onNode(hasContentDescription("Start recording")).performClick()

        acceptCaptureConsent()
        waitFor {
            ScreenRecordingService.current.first { it is ScreenRecordingState.Recording }
        }
        compose.onNode(hasText(SHEET_TITLE)).assertDoesNotExist()
    }

    @Test
    fun continuingOpensSettingsAndRecordingStartsWithTheOverlayOnReturn() {
        overlay(allowed = false)
        openRecorderScreen()
        compose.onNode(hasTestTag("recording-source")).performClick()
        compose.onNode(hasText("Screen") and hasTestTag("source-SCREEN")).performClick()
        compose.onNode(hasContentDescription("Start recording")).performClick()
        compose.onNode(hasText("Open Settings")).performClick()

        assertTrue(device.wait(Until.hasObject(By.pkg(SETTINGS)), WAIT_MILLIS))
        overlay(allowed = true)
        acceptCaptureConsent()
        waitFor {
            ScreenRecordingService.current.first { it is ScreenRecordingState.Recording }
        }
        device.pressHome()

        assertNotNull(device.wait(Until.findObject(By.desc(BUBBLE)), WAIT_MILLIS))
    }

    @Test
    fun comingBackFromSettingsWithoutThePermissionRecordsWithoutTheOverlay() {
        overlay(allowed = false)
        openRecorderScreen()
        compose.onNode(hasTestTag("recording-source")).performClick()
        compose.onNode(hasText("Screen") and hasTestTag("source-SCREEN")).performClick()
        compose.onNode(hasContentDescription("Start recording")).performClick()
        compose.onNode(hasText("Open Settings")).performClick()

        assertTrue(device.wait(Until.hasObject(By.pkg(SETTINGS)), WAIT_MILLIS))
        device.pressBack()
        acceptCaptureConsent()
        waitFor {
            ScreenRecordingService.current.first { it is ScreenRecordingState.Recording }
        }
        device.pressHome()

        assertFalse(device.wait(Until.hasObject(By.desc(PAUSE)), ABSENT_MILLIS))
    }

    @Test
    fun revokingThePermissionMidRecordingRemovesTheOverlayAndKeepsRecording() {
        overlay(allowed = true)
        startInstant()
        device.pressHome()
        assertNotNull(device.wait(Until.findObject(By.desc(BUBBLE)), WAIT_MILLIS))

        overlay(allowed = false)

        assertTrue(device.wait(Until.gone(By.desc(BUBBLE)), WAIT_MILLIS))
        assertTrue(ScreenRecordingService.current.value is ScreenRecordingState.Recording)
    }

    @Test
    fun signingOutDuringARecordingTakesTheOverlayDown() {
        overlay(allowed = true)
        startInstant()
        device.pressHome()
        assertNotNull(device.wait(Until.findObject(By.desc(BUBBLE)), WAIT_MILLIS))

        waitFor { app.services.removeLocalData() }

        assertTrue(device.wait(Until.gone(By.desc(BUBBLE)), WAIT_MILLIS))
        assertTrue(device.wait(Until.gone(By.desc(PAUSE)), WAIT_MILLIS))
    }

    @Test
    fun theOverlayNeverTakesFocusOrTouchesOutsideItsOwnWindows() {
        overlay(allowed = true)
        startInstant()
        device.pressHome()
        assertNotNull(device.wait(Until.findObject(By.desc(BUBBLE)), WAIT_MILLIS))

        val windows = shell("dumpsys window windows").split(Regex("\\n  Window #"))
        for (title in listOf(BUBBLE_WINDOW, CONTROLS_WINDOW)) {
            val window = windows.singleOrNull { it.lineSequence().first().contains(title) }
            assertNotNull(title, window)
            val flags = Regex("fl=([A-Z_ ]+)").find(window!!)!!.groupValues[1].split(" ")
            assertTrue(title, "NOT_FOCUSABLE" in flags)
            assertTrue(title, "NOT_TOUCH_MODAL" in flags)
            assertFalse(title, "WATCH_OUTSIDE_TOUCH" in flags)
            assertFalse(title, "SECURE" in flags)
        }
    }

    @Test
    fun stoppingFromThePillOutsideCapHandsOverTheLink() {
        overlay(allowed = true)
        startInstant()
        device.pressHome()
        await { relay.stored.containsKey("segments/video/segment_002.m4s") }

        tap(STOP)
        waitFor { ScreenRecordingService.current.first { it == ScreenRecordingState.Idle } }

        await { postedTexts().any { it in LINK_READY } }
        notificationManager().cancelAll()
    }

    @Test
    fun anotherAppTakingTheCameraTakesTheBubbleDownAndKeepsRecording() {
        overlay(allowed = true)
        startInstant()
        device.pressHome()
        assertNotNull(device.wait(Until.findObject(By.desc(BUBBLE)), WAIT_MILLIS))

        val thread = HandlerThread("camera-taker").apply { start() }
        val taken = takeCamera(Handler(thread.looper))
        try {
            assertTrue(device.wait(Until.gone(By.desc(BUBBLE)), WAIT_MILLIS))
            assertTrue(ScreenRecordingService.current.value is ScreenRecordingState.Recording)
            assertNotNull(device.findObject(By.desc(PAUSE)) ?: device.findObject(By.desc(HANDLE)))
        } finally {
            taken.close()
            thread.quitSafely()
        }
    }

    @Test
    fun whenTheBubbleGoesTheNotificationStopsSayingTheCameraIsRecorded() {
        overlay(allowed = true)
        startInstant()
        device.pressHome()
        assertNotNull(device.wait(Until.findObject(By.desc(BUBBLE)), WAIT_MILLIS))
        assertTrue(postedTexts().contains(WITH_CAMERA))
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            assertTrue(recordsCamera())
        }

        overlay(allowed = false)

        assertTrue(device.wait(Until.gone(By.desc(BUBBLE)), WAIT_MILLIS))
        await { postedTexts().let { WITHOUT_CAMERA in it && WITH_CAMERA !in it } }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            assertFalse(recordsCamera())
        }
        assertTrue(ScreenRecordingService.current.value is ScreenRecordingState.Recording)
    }

    @Test
    fun backingOutOfTheSheetStartsNothingAndAsksAgainNextTime() {
        overlay(allowed = false)
        openRecorderScreen()
        compose.onNode(hasTestTag("recording-source")).performClick()
        compose.onNode(hasText("Screen") and hasTestTag("source-SCREEN")).performClick()
        compose.onNode(hasContentDescription("Start recording")).performClick()
        compose.onNode(hasText(SHEET_TITLE)).assertExists()

        device.pressBack()

        compose.waitUntil(WAIT_MILLIS) {
            compose.onAllNodes(hasText(SHEET_TITLE)).fetchSemanticsNodes().isEmpty()
        }
        assertFalse(
            device.wait(
                Until.hasObject(By.text(START).pkg(Pattern.compile("^(?!${app.packageName}$).*"))),
                ABSENT_MILLIS,
            )
        )
        assertEquals(ScreenRecordingState.Idle, ScreenRecordingService.current.value)
        assertFalse(waitFor { app.services.capture.overlayDeclined.first() })
        compose.onNode(hasContentDescription("Start recording")).performClick()
        compose.onNode(hasText(SHEET_TITLE)).assertExists()
    }

    @Test
    fun returningFromTheOverlaySettingsStartsTheRecordingWithTheOverlay() {
        overlay(allowed = false)
        openRecorderScreen()
        compose.onNode(hasTestTag("recording-source")).performClick()
        compose.onNode(hasText("Screen") and hasTestTag("source-SCREEN")).performClick()
        compose.onNode(hasContentDescription("Start recording")).performClick()
        compose.onNode(hasText("Open Settings")).performClick()
        assertTrue(device.wait(Until.hasObject(By.pkg(SETTINGS)), WAIT_MILLIS))
        overlay(allowed = true)

        assertNotNull(device.wait(Until.findObject(By.text(START)), WAIT_MILLIS))
        acceptCaptureConsent()
        waitFor {
            ScreenRecordingService.current.first { it is ScreenRecordingState.Recording }
        }
        device.pressHome()

        assertNotNull(device.wait(Until.findObject(By.desc(BUBBLE)), WAIT_MILLIS))
    }

    @Test
    fun aBubbleAtTheTopStaysBelowATallCutout() {
        val display = app.getSystemService(DisplayManager::class.java).getDisplay(0)
        assumeTrue(display.cutout != null)
        overlay(allowed = true)
        waitFor {
            app.services.capture.setBubble(
                BubbleSpot(OverlaySide.RIGHT, 0.0, BubbleSpot.DEFAULT.size)
            )
        }
        startInstant()
        device.pressHome()
        assertNotNull(device.wait(Until.findObject(By.desc(BUBBLE)), WAIT_MILLIS))
        val cutout = display.cutout!!.safeInsetTop
        await { frame(BUBBLE_WINDOW)?.let { it.top >= cutout } == true }
        save("overlay-tall-cutout")
    }

    @Test
    fun turningTheScreenTheOtherWayKeepsTheBubbleClearOfTheSystemBars() {
        overlay(allowed = true)
        startInstant()
        assertNotNull(device.wait(Until.findObject(By.desc(BUBBLE)), WAIT_MILLIS))
        openPlainPage()
        try {
            device.setOrientationRight()
            await { displaySize().let { (width, height) -> width > height } }
            val (width, height) = displaySize()
            val margin = (12 * app.resources.displayMetrics.density).roundToInt()
            val bar = frame(NAVIGATION_BAR_WINDOW)
            val cutout =
                app.getSystemService(DisplayManager::class.java)
                    .getDisplay(0)
                    .cutout
                    ?.safeInsetRight ?: 0
            await {
                frame(BUBBLE_WINDOW)?.let {
                    it.right == width - cutout - margin &&
                        (bar == null || !Rect.intersects(it, bar))
                } == true
            }
            save("overlay-reverse-landscape")
        } finally {
            device.setOrientationNatural()
            leavePlainPage()
        }
    }

    private fun screenPixel(x: Int, y: Int): Int =
        checkNotNull(instrumentation.uiAutomation.takeScreenshot()).getPixel(x, y)

    private fun touch(
        action: Int,
        down: Long,
        x: Int,
        y: Int,
        at: Long = SystemClock.uptimeMillis(),
    ) {
        val event = MotionEvent.obtain(down, at, action, x.toFloat(), y.toFloat(), 0)
        event.source = InputDevice.SOURCE_TOUCHSCREEN
        assertTrue(instrumentation.uiAutomation.injectInputEvent(event, true))
        event.recycle()
    }

    private fun takeCamera(handler: Handler): CameraDevice {
        val manager = app.getSystemService(CameraManager::class.java)
        val facing =
            if (BubbleCamera.facing.value == CameraCapture.Facing.FRONT)
                CameraCharacteristics.LENS_FACING_FRONT
            else CameraCharacteristics.LENS_FACING_BACK
        val id =
            manager.cameraIdList.firstOrNull {
                manager.getCameraCharacteristics(it).get(CameraCharacteristics.LENS_FACING) ==
                    facing
            } ?: manager.cameraIdList.first()
        val opened = CompletableDeferred<CameraDevice>()
        manager.openCamera(
            id,
            object : CameraDevice.StateCallback() {
                override fun onOpened(camera: CameraDevice) {
                    opened.complete(camera)
                }

                override fun onDisconnected(camera: CameraDevice) {
                    camera.close()
                    opened.completeExceptionally(IllegalStateException("disconnected"))
                }

                override fun onError(camera: CameraDevice, error: Int) {
                    camera.close()
                    opened.completeExceptionally(IllegalStateException("error $error"))
                }
            },
            handler,
        )
        return waitFor { opened.await() }
    }

    private fun displaySize(): Pair<Int, Int> =
        DISPLAY.find(shell("dumpsys window displays").substringAfter("mDisplayId=0"))!!
            .destructured
            .let { (width, height) -> width.toInt() to height.toInt() }

    private fun notificationManager(): NotificationManager =
        app.getSystemService(NotificationManager::class.java)

    private fun postedTexts(): List<String> =
        notificationManager().activeNotifications.flatMap {
            listOfNotNull(
                it.notification.extras.getCharSequence(Notification.EXTRA_TITLE)?.toString(),
                it.notification.extras.getCharSequence(Notification.EXTRA_TEXT)?.toString(),
            )
        }

    private fun recordsCamera(): Boolean =
        FOREGROUND_TYPES.find(
                shell(
                    "dumpsys activity services ${app.packageName}/${ScreenRecordingService::class.java.name}"
                )
            )
            ?.groupValues
            ?.get(1)
            ?.toInt(16)
            ?.let { it and ServiceInfo.FOREGROUND_SERVICE_TYPE_CAMERA != 0 } == true

    private fun window(title: String): String? =
        shell("dumpsys window windows").split(Regex("\\n  Window #")).singleOrNull {
            it.lineSequence().first().contains(title)
        }

    private fun frame(title: String): Rect? {
        val window = window(title) ?: return null
        val (left, top, right, bottom) = FRAME.find(window)?.destructured ?: return null
        return Rect(left.toInt(), top.toInt(), right.toInt(), bottom.toInt())
    }

    // Both ways across slide on their own, so one edge arriving says nothing about the other.
    private fun restingPlace(spot: BubbleSpot): Rect {
        val metrics = app.getSystemService(WindowManager::class.java).currentWindowMetrics
        val insets =
            metrics.windowInsets.getInsetsIgnoringVisibility(
                WindowInsets.Type.systemBars() or WindowInsets.Type.displayCutout()
            )
        val area =
            OverlayArea(
                metrics.bounds.left + insets.left,
                metrics.bounds.top + insets.top,
                metrics.bounds.right - insets.right,
                metrics.bounds.bottom - insets.bottom,
                app.resources.displayMetrics.density.toDouble(),
            )
        val place = BubbleLayout.place(spot, area)
        return Rect(place.x, place.y, place.x + place.size, place.y + place.size)
    }

    private fun controlsAre(width: Int): Boolean =
        frame(CONTROLS_WINDOW)?.let {
            abs(it.width() - width * app.resources.displayMetrics.density) <= 3f
        } == true

    private fun controlsAreTuckedAway(): Boolean =
        device.findObject(By.desc(HANDLE))?.visibleBounds?.let {
            it.width() < SLIVER_WIDTH * app.resources.displayMetrics.density
        } == true

    private fun Rect.onRightEdgeInside(width: Int, height: Int) =
        left >= 0 && top >= 0 && right <= width && bottom <= height && centerX() > width / 2

    private fun overlay(allowed: Boolean) {
        shell(
            "appops set ${app.packageName} SYSTEM_ALERT_WINDOW ${if (allowed) "allow" else "deny"}"
        )
    }

    private fun openRecorderScreen() {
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

    private fun startInstant() {
        openRecorderScreen()
        beginInstant()
    }

    private fun beginInstant() {
        compose.onNode(hasTestTag("recording-source")).performClick()
        compose.onNode(hasText("Screen") and hasTestTag("source-SCREEN")).performClick()
        compose.onNode(hasContentDescription("Start recording")).performClick()
        awaitInstant()
    }

    private fun awaitInstant() {
        acceptCaptureConsent()
        waitFor {
            ScreenRecordingService.current.first { it is ScreenRecordingState.Recording }
        }
    }

    private fun startStudio() {
        openRecorderScreen()
        compose.onNode(hasContentDescription("Studio Mode")).performClick()
        compose.onNode(hasContentDescription("Start recording")).performClick()
        acceptCaptureConsent()
        waitFor {
            StudioRecordingService.current.first { it is StudioRecordingState.Recording }
        }
    }

    private fun <T> waitFor(block: suspend () -> T): T = runBlocking {
        withTimeout(WAIT_MILLIS) { block() }
    }

    private fun <T> onMain(block: suspend () -> T): T = waitFor {
        withContext(Dispatchers.Main) { block() }
    }

    private fun startFromTheTile() {
        app.startActivity(
            Intent(app, RecorderStartActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        )
        acceptCaptureConsent()
    }

    private fun countDownOverABluePage(mode: String): List<Rect> {
        overlay(allowed = true)
        openRecorderScreen()
        app.services.settings.setRecordingCountdownSeconds(5)
        app.services.settings.setRecordingCameraOn(false)
        waitFor { app.services.capture.setMode(mode) }
        val tests = instrumentation.context
        app.startActivity(
            Intent()
                .setClassName(tests.packageName, BlueActivity::class.java.name)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        )
        assertTrue(device.wait(Until.hasObject(By.pkg(tests.packageName)), WAIT_MILLIS))
        startFromTheTile()
        val words = device.wait(Until.findObject(By.text(STARTS_IN)), WAIT_MILLIS)
        assertNotNull(words)
        return listOf(words.visibleBounds, device.findObject(By.desc("Cancel")).visibleBounds)
    }

    private fun assertCountdownIsNotIn(film: File, countdown: List<Rect>) {
        var seen = 0
        decode(film) { picture ->
            val scale = picture.width.toFloat() / device.displayWidth
            for (part in countdown) {
                for (x in part.left until part.right step 4) {
                    val colour =
                        picture.getPixel((x * scale).toInt(), (part.centerY() * scale).toInt())
                    if (Color.blue(colour) < 200 || Color.red(colour) > 60) {
                        File(app.cacheDir, "overlay-start-$seen.png").outputStream().use {
                            picture.compress(Bitmap.CompressFormat.PNG, 100, it)
                        }
                        fail("Picture $seen has ${Integer.toHexString(colour)} at $x")
                    }
                }
            }
            seen++
            seen < FIRST_PICTURES
        }
        assertTrue("$seen pictures", seen > 1)
    }

    // A phone with too much to do draws late. This holds back every step of the countdown's way out
    // in the same way, until the recording is well under way.
    private inner class LateFrames : Choreographer.FrameCallback {
        fun start() = instrumentation.runOnMainSync {
            Choreographer.getInstance().postFrameCallback(this)
        }

        override fun doFrame(frameTimeNanos: Long) {
            val recording =
                ScreenRecordingService.current.value as? TimedRecordingState
                    ?: StudioRecordingService.current.value as? TimedRecordingState
            if ((recording?.elapsed(System.currentTimeMillis()) ?: 0) > SHORT_MILLIS) return
            SystemClock.sleep(LATE_MILLIS)
            Choreographer.getInstance().postFrameCallback(this)
        }
    }

    private fun bubbleIsClearOf(vararg controls: String): Boolean {
        val bubble = device.findObject(By.desc(BUBBLE))?.visibleBounds ?: return false
        return controls.all { control ->
            val taken = device.findObject(By.desc(control))?.visibleBounds ?: return false
            !Rect.intersects(taken, bubble)
        }
    }

    private fun openControls() {
        val handle = device.wait(Until.findObject(By.desc(HANDLE)), WAIT_MILLIS)
        assertNotNull(handle)
        handle.click()
        assertNotNull(device.wait(Until.findObject(By.desc(STOP)), WAIT_MILLIS))
    }

    private fun tap(description: String): Point {
        val either = Pattern.compile("${Pattern.quote(description)}|${Pattern.quote(HANDLE)}")
        val shown = device.wait(Until.findObject(By.desc(either)), WAIT_MILLIS)
        assertNotNull(description, shown)
        if (shown.contentDescription == HANDLE) shown.click()
        val target = device.wait(Until.findObject(By.desc(description)), WAIT_MILLIS)
        assertNotNull(description, target)
        return target.visibleCenter.also { target.click() }
    }

    private fun resume() {
        tap(RESUME)
        assertTrue(device.wait(Until.gone(By.desc(RESUME)), WAIT_MILLIS))
    }

    private fun openPlainPage() {
        val page = "${instrumentation.context.packageName}/${PlainPageActivity::class.java.name}"
        shell("am start -W -n $page")
        assertTrue(device.wait(Until.hasObject(By.desc(PLAIN_PAGE)), WAIT_MILLIS))
    }

    // Home and not Back: a page being rebuilt for the turned screen has no window to hear Back.
    private fun leavePlainPage() {
        device.pressHome()
        assertTrue(device.wait(Until.gone(By.desc(PLAIN_PAGE)), WAIT_MILLIS))
    }

    private fun awaitMore(track: File) {
        val written = track.length()
        await { track.length() > written }
    }

    private fun trackDuration(file: File): Double {
        val extractor = MediaExtractor()
        extractor.setDataSource(file.path)
        val format =
            (0 until extractor.trackCount)
                .map { extractor.getTrackFormat(it) }
                .first { it.getString(MediaFormat.KEY_MIME)!!.startsWith("video") }
        extractor.release()
        return format.getLong(MediaFormat.KEY_DURATION) / 1_000_000.0
    }

    private fun studioRecording(): String {
        val root = app.services.studioProjects.directory("x").parentFile!!
        return root.listFiles()!!.single { it.isDirectory }.name
    }

    private fun frame(video: File, at: Double = 0.0): Bitmap {
        var frame: Bitmap? = null
        decode(video, at) {
            frame = it
            false
        }
        return checkNotNull(frame)
    }

    private fun decode(video: File, at: Double = 0.0, more: (Bitmap) -> Boolean) {
        val extractor = MediaExtractor()
        extractor.setDataSource(video.path)
        val track =
            (0 until extractor.trackCount).first {
                extractor.getTrackFormat(it).getString(MediaFormat.KEY_MIME)!!.startsWith("video/")
            }
        extractor.selectTrack(track)
        if (at > 0) {
            extractor.seekTo((at * 1_000_000).toLong(), MediaExtractor.SEEK_TO_PREVIOUS_SYNC)
        }
        val format = extractor.getTrackFormat(track)
        format.setInteger(
            MediaFormat.KEY_COLOR_FORMAT,
            MediaCodecInfo.CodecCapabilities.COLOR_FormatYUV420Flexible,
        )
        val mime = format.getString(MediaFormat.KEY_MIME)!!
        val decoder =
            MediaCodecList(MediaCodecList.REGULAR_CODECS).codecInfos.first {
                !it.isEncoder && it.isSoftwareOnly && mime in it.supportedTypes
            }
        val codec = MediaCodec.createByCodecName(decoder.name)
        codec.configure(format, null, null, 0)
        codec.start()
        val info = MediaCodec.BufferInfo()
        var wanted = true
        var fed = false
        var drained = false
        while (wanted && !drained) {
            if (!fed) {
                val input = codec.dequeueInputBuffer(CODEC_TIMEOUT_US)
                if (input >= 0) {
                    val size = extractor.readSampleData(codec.getInputBuffer(input)!!, 0)
                    fed = size < 0
                    codec.queueInputBuffer(
                        input,
                        0,
                        size.coerceAtLeast(0),
                        extractor.sampleTime,
                        if (fed) MediaCodec.BUFFER_FLAG_END_OF_STREAM else 0,
                    )
                    extractor.advance()
                }
            }
            val output = codec.dequeueOutputBuffer(info, CODEC_TIMEOUT_US)
            if (output < 0) continue
            drained = info.flags and MediaCodec.BUFFER_FLAG_END_OF_STREAM != 0
            if (info.size > 0) wanted = more(codec.getOutputImage(output)!!.use(::bitmap))
            codec.releaseOutputBuffer(output, false)
        }
        codec.stop()
        codec.release()
        extractor.release()
    }

    private fun bitmap(image: Image): Bitmap {
        val crop = image.cropRect
        val (luma, blue, red) = image.planes
        val pixels = IntArray(crop.width() * crop.height())
        for (row in 0 until crop.height()) {
            val y = crop.top + row
            for (column in 0 until crop.width()) {
                val x = crop.left + column
                val chroma = (y / 2) * blue.rowStride + (x / 2) * blue.pixelStride
                val c =
                    1.164f *
                        ((luma.buffer.get(y * luma.rowStride + x * luma.pixelStride).toInt() and
                            0xff) - 16)
                val d = (blue.buffer.get(chroma).toInt() and 0xff) - 128
                val e =
                    (red.buffer.get((y / 2) * red.rowStride + (x / 2) * red.pixelStride).toInt() and
                        0xff) - 128
                pixels[row * crop.width() + column] =
                    Color.rgb(
                        (c + 1.596f * e).roundToInt().coerceIn(0, 255),
                        (c - 0.392f * d - 0.813f * e).roundToInt().coerceIn(0, 255),
                        (c + 2.017f * d).roundToInt().coerceIn(0, 255),
                    )
            }
        }
        return Bitmap.createBitmap(pixels, crop.width(), crop.height(), Bitmap.Config.ARGB_8888)
    }

    private fun save(name: String) {
        assertTrue(device.takeScreenshot(File(app.cacheDir, "$name-${Build.VERSION.SDK_INT}.png")))
    }

    private fun acceptCaptureConsent() {
        val start = device.wait(Until.findObject(By.text(START)), WAIT_MILLIS)
        assertNotNull(start)
        start.click()
    }

    private fun await(signal: () -> Boolean) = compose.waitUntil(SETUP_MILLIS, signal)

    private companion object {
        private var tallCutout = false

        @JvmStatic
        @BeforeClass
        fun showATallCutout() {
            val overlays = shell("cmd overlay list android")
            if (TALL_CUTOUT !in overlays || "[x] $TALL_CUTOUT" in overlays) return
            val device = UiDevice.getInstance(InstrumentationRegistry.getInstrumentation())
            val withoutTall = builtInCutout()
            shell("cmd overlay enable $TALL_CUTOUT")
            tallCutout = true
            device.wait({ builtInCutout() != withoutTall }, SETUP_MILLIS)
            // Android 10 applies an overlay change to the window manager straight after posting
            // it to the display thread, so the window manager can read the old cutout and keep
            // it. Turning the screen once the display service has the new cutout makes the
            // window manager read it again.
            device.setOrientationLeft()
            device.setOrientationNatural()
            val display =
                ApplicationProvider.getApplicationContext<DebugCapApplication>()
                    .getSystemService(DisplayManager::class.java)
                    .getDisplay(0)
            device.wait({ display.cutout != null }, SETUP_MILLIS)
        }

        @JvmStatic
        @AfterClass
        fun removeTheTallCutout() {
            if (tallCutout) shell("cmd overlay disable $TALL_CUTOUT")
        }

        private fun builtInCutout(): String =
            shell("dumpsys display")
                .lineSequence()
                .first { it.contains("DisplayDeviceInfo{\"Built-in Screen\"") }
                .substringAfter(", cutout ", "")
                .substringBefore(", touch ")

        private fun shell(command: String): String =
            ParcelFileDescriptor.AutoCloseInputStream(
                    InstrumentationRegistry.getInstrumentation()
                        .uiAutomation
                        .executeShellCommand(command)
                )
                .use { it.readBytes().decodeToString() }

        const val BUBBLE =
            "Camera bubble. Drag to move, pinch or double-tap to resize, tap to change shape."
        val STARTS_IN: Pattern = Pattern.compile("Starts in \\d+")
        const val LATE_MILLIS = 150L
        const val FIRST_PICTURES = 40
        const val PAUSE = "Pause recording"
        const val RESUME = "Resume recording"
        const val STOP = "Stop recording"
        const val INK_WINDOW = "Cap drawing"
        const val DRAW = "Draw on the screen"
        const val DRAW_DONE = "Stop drawing"
        const val CLOSE = "Close recording controls"
        const val FADES = "Fade after 3 seconds"
        const val DIAL_WIDTH = 80
        const val SLIVER_WIDTH = 32
        const val DRAW_STEPS = 40
        const val HANDLE = "Show recording controls"
        const val OFF = "Floating controls off"
        const val SHEET_TITLE = "Keep Cap on top while you record"
        const val SETTINGS = "com.android.settings"
        const val WAIT_MILLIS = 10_000L
        const val SETUP_MILLIS = 60_000L
        const val SHORT_MILLIS = 1_000L
        const val ABSENT_MILLIS = 3_000L
        const val AUTO_HIDE_MILLIS = 3_000L
        const val SLACK_MILLIS = 1_500L
        const val PAUSE_DRIFT_SECONDS = 0.05
        const val RING_INSET = 1.5f
        const val CODEC_TIMEOUT_US = 10_000L
        const val DRAG_SPEED = 400
        const val BUBBLE_WINDOW = "Cap camera bubble"
        const val CONTROLS_WINDOW = "Cap recording controls"
        const val NAVIGATION_BAR_WINDOW = "NavigationBar"
        const val TALL_CUTOUT = "com.android.internal.display.cutout.emulation.tall"
        val LINK_READY = setOf("Link copied", "Ready to share")
        const val WITH_CAMERA = "Recording screen and camera"
        const val WITHOUT_CAMERA = "Recording your screen"
        val DISPLAY = Regex("cur=(\\d+)x(\\d+)")
        val FOREGROUND_TYPES = Regex("types=0x(\\p{XDigit}+)")
        val FRAME = Regex("(?:mFrame| frame)=\\[(-?\\d+),(-?\\d+)\\]\\[(-?\\d+),(-?\\d+)\\]")
        val START: Pattern =
            Pattern.compile("Start( now| recording)?|Share screen|Next", Pattern.CASE_INSENSITIVE)
    }
}
