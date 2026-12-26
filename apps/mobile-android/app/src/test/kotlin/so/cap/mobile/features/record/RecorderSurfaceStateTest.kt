package so.cap.mobile.features.record

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import so.cap.kit.RecorderLaunchMode
import so.cap.mobile.services.ScreenRecordingState
import so.cap.mobile.services.StudioRecordingState

class RecorderSurfaceStateTest {
    private fun capture(
        mode: RecorderLaunchMode = RecorderLaunchMode.INSTANT,
        paused: Boolean = false,
        elapsedMillis: Long = 5_000,
        measuredAtMillis: Long = 10_000,
    ) = ActiveCapture(mode, paused, elapsedMillis, measuredAtMillis)

    @Test
    fun screenCountdownKeepsSharesPendingUntilCancelledOrStopped() {
        val surface = recorderSurfaceState(emptyList(), null)
        val studio = StudioRecordingState.Idle

        assertTrue(surface.blocksShare(ScreenRecordingState.Counting(5_000), studio))
        assertNull(surface.active)
        assertEquals(RecorderSurfaceStatus.Idle, surface.status)
        assertTrue(surface.blocksShare(ScreenRecordingState.Recording(5_000), studio))
        val paused = ScreenRecordingState.Recording(5_000, pausedAt = 6_000)
        assertTrue(surface.blocksShare(paused, studio))
        assertFalse(surface.blocksShare(ScreenRecordingState.Idle, studio))
    }

    @Test
    fun studioCountdownKeepsSharesPendingUntilCancelledOrStopped() {
        val surface = recorderSurfaceState(emptyList(), null)
        val screen = ScreenRecordingState.Idle

        assertTrue(surface.blocksShare(screen, StudioRecordingState.Counting(5_000)))
        assertNull(surface.active)
        assertEquals(RecorderSurfaceStatus.Idle, surface.status)
        assertTrue(surface.blocksShare(screen, StudioRecordingState.Recording(5_000)))
        val paused = StudioRecordingState.Recording(5_000, pausedAt = 6_000)
        assertTrue(surface.blocksShare(screen, paused))
        assertFalse(surface.blocksShare(screen, StudioRecordingState.Idle))
    }

    @Test
    fun cameraKeepsSharesPendingWhenScreenIsIdle() {
        val surface = recorderSurfaceState(listOf(capture()), null)

        assertTrue(surface.blocksShare(ScreenRecordingState.Idle, StudioRecordingState.Idle))
    }

    @Test
    fun idleUsesTheChosenMode() {
        val state =
            recorderSurfaceState(
                captures = listOf(null),
                chosenMode = RecorderLaunchMode.SCREENSHOT.name,
            )

        assertEquals(RecorderSurfaceStatus.Idle, state.status)
        assertEquals(RecorderLaunchMode.SCREENSHOT, state.mode)
        assertNull(state.active)
        assertEquals(0L, state.elapsedMillis(20_000))
    }

    @Test
    fun liveElapsedCountsForwardFromTheLastMeasurement() {
        val active = capture()
        val state =
            recorderSurfaceState(
                captures = listOf(active),
                chosenMode = RecorderLaunchMode.STUDIO.name,
            )

        assertEquals(RecorderSurfaceStatus.Live, state.status)
        assertEquals(RecorderLaunchMode.INSTANT, state.mode)
        assertEquals(8_000, state.elapsedMillis(13_000))
    }

    @Test
    fun pausedElapsedDoesNotCountForward() {
        val active = capture(paused = true)
        val state =
            recorderSurfaceState(
                captures = listOf(active),
                chosenMode = null,
            )

        assertEquals(RecorderSurfaceStatus.Paused, state.status)
        assertEquals(5_000, state.elapsedMillis(30_000))
    }

    @Test
    fun screenCaptureWinsWhenBothRecordersAreActive() {
        val screen = capture(RecorderLaunchMode.SCREENSHOT)
        val camera = capture(RecorderLaunchMode.INSTANT, paused = true)
        val state =
            recorderSurfaceState(
                captures = listOf(screen, camera),
                chosenMode = null,
            )

        assertEquals(RecorderSurfaceStatus.Live, state.status)
        assertEquals(RecorderLaunchMode.SCREENSHOT, state.mode)
    }

    @Test
    fun refreshingALiveCaptureAdvancesItsClockBase() {
        val refreshed = capture().refreshElapsed(13_000)

        assertEquals(8_000, refreshed.elapsedMillis)
        assertEquals(13_000, refreshed.measuredAtMillis)
        assertEquals(9_000, refreshed.elapsedNow(14_000))
    }

    @Test
    fun refreshingAPausedCaptureKeepsItsFrozenElapsed() {
        val refreshed = capture(paused = true).refreshElapsed(30_000)

        assertEquals(5_000, refreshed.elapsedMillis)
        assertEquals(5_000, refreshed.elapsedNow(31_000))
    }

    @Test
    fun unknownStoredModesFallBackToInstantUnchosen() {
        val state =
            recorderSurfaceState(
                captures = listOf(null),
                chosenMode = "unknown",
            )

        assertEquals(RecorderLaunchMode.INSTANT, state.mode)
    }

    @Test
    fun aCountdownSaysEachSecondOnceAndNothingWhenAPictureCouldShowIt() {
        val start = RecorderStart(RecorderLaunchMode.STUDIO, atMillis = 10_000)
        val said = mutableListOf<Int>()
        var now = 7_000L
        while (true) {
            said += start.secondsLeft(now) ?: break
            now += start.untilNextSecond(now)
        }

        assertEquals(listOf(3, 2, 1), said)
        assertEquals(9_400L, now)
        assertEquals(0L, start.untilNextSecond(now))
    }

    @Test
    fun aRecordingThatRunsIsNoLongerStarting() {
        val start = RecorderStart(RecorderLaunchMode.STUDIO, atMillis = 10_000, floats = true)

        val counting = recorderSurfaceState(emptyList(), null, start)
        assertEquals(RecorderSurfaceStatus.Starting, counting.status)
        assertEquals(RecorderLaunchMode.STUDIO, counting.mode)
        assertEquals(start, counting.start)

        assertNull(recorderSurfaceState(listOf(capture()), null, start).start)
    }
}
