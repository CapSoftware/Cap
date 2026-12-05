package so.cap.mobile.features.cap

import kotlin.time.Duration.Companion.milliseconds
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import so.cap.mobile.app.ModelClock

class ControlsStateTest {
    private val clock = ModelClock()
    private val controls = ControlsState(clock.scope)

    @Test
    fun theControlsHideThreeSecondsAfterPlaybackStarts() {
        controls.playingChanged(true)

        clock.advance(ControlsState.HIDE_AFTER - 1.milliseconds)
        assertTrue(controls.visible)
        clock.advance(1.milliseconds)
        assertFalse(controls.visible)
    }

    @Test
    fun theControlsStayWhilePaused() {
        controls.show()

        clock.advance(ControlsState.HIDE_AFTER * 2)

        assertTrue(controls.visible)
    }

    @Test
    fun pausingShowsTheControlsAndKeepsThem() {
        controls.playingChanged(true)
        clock.advance(ControlsState.HIDE_AFTER)
        assertFalse(controls.visible)

        controls.playingChanged(false)
        clock.advance(ControlsState.HIDE_AFTER * 2)

        assertTrue(controls.visible)
    }

    @Test
    fun aTapHidesTheControlsAtOnceDuringPlaybackAndATapShowsThemAgain() {
        controls.playingChanged(true)

        controls.toggle()
        assertFalse(controls.visible)

        controls.toggle()
        assertTrue(controls.visible)
        clock.advance(ControlsState.HIDE_AFTER)
        assertFalse(controls.visible)
    }

    @Test
    fun aTapWhilePausedLeavesTheControlsUp() {
        controls.toggle()

        assertTrue(controls.visible)
    }

    @Test
    fun usingAControlRestartsTheCountdown() {
        controls.playingChanged(true)
        clock.advance(ControlsState.HIDE_AFTER - 500.milliseconds)

        controls.show()
        clock.advance(ControlsState.HIDE_AFTER - 1.milliseconds)

        assertTrue(controls.visible)
    }

    @Test
    fun theControlsStayUpWhileScrubbing() {
        controls.playingChanged(true)
        controls.isScrubbing = true

        clock.advance(ControlsState.HIDE_AFTER * 2)

        assertTrue(controls.visible)
    }
}
