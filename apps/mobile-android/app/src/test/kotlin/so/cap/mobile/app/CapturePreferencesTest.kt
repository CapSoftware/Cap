package so.cap.mobile.app

import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.cancel
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import so.cap.kit.BubbleSpot
import so.cap.kit.OverlaySide

class CapturePreferencesTest {
    @get:Rule val folder = TemporaryFolder()

    private val file by lazy { folder.root.resolve("datastore/capture.preferences_pb") }

    @Test
    fun theBubbleStartsInItsDefaultPlace() = runBlocking {
        assertEquals(BubbleSpot.DEFAULT, CapturePreferences(file).bubble())
    }

    @Test
    fun aMovedAndResizedBubbleIsRemembered() = runBlocking {
        val preferences = CapturePreferences(file)
        val spot = BubbleSpot(OverlaySide.LEFT, 0.25, 160.0)

        preferences.setBubble(spot)

        assertEquals(spot, preferences.bubble())
    }

    @Test
    fun aStoredBubbleOutsideTheAllowedRangeIsHeldInside() = runBlocking {
        val preferences = CapturePreferences(file)

        preferences.setBubble(BubbleSpot(OverlaySide.RIGHT, 4.0, 900.0))

        assertEquals(BubbleSpot(OverlaySide.RIGHT, 1.0, BubbleSpot.MAX_SIZE), preferences.bubble())
    }

    @Test
    fun aResetForgetsTheModeTheBubbleAndADecline() = runBlocking {
        val preferences = CapturePreferences(file)
        preferences.setMode("STUDIO")
        preferences.setInstantMode("SCREEN")
        preferences.setOneApp(true)
        preferences.setBubble(BubbleSpot(OverlaySide.LEFT, 0.25, 160.0))
        preferences.setOverlayDeclined(true)
        withTimeout(WAIT_MILLIS) {
            preferences.selectionUpdates.first {
                it == CaptureSelection("STUDIO", "SCREEN", oneApp = true)
            }
            preferences.overlayDeclined.first { it }
        }

        preferences.reset()

        assertEquals(CaptureSelection(null, null), preferences.selection())
        assertEquals(BubbleSpot.DEFAULT, preferences.bubble())
        assertEquals(false, preferences.overlayDeclined.first())
    }

    @Test
    fun anUnreadableFileReadsAsTheDefaults() = runBlocking {
        file.parentFile?.mkdirs()
        file.writeText("not a preferences file")
        val preferences = CapturePreferences(file)

        assertEquals(BubbleSpot.DEFAULT, preferences.bubble())
        assertEquals(false, preferences.overlayDeclined.first())
    }

    @Test
    fun decliningTheOverlayIsRememberedUntilItIsAllowed() = runBlocking {
        val preferences = CapturePreferences(file)
        assertEquals(false, preferences.overlayDeclined.first())

        preferences.setOverlayDeclined(true)
        assertEquals(true, withTimeout(WAIT_MILLIS) { preferences.overlayDeclined.first { it } })

        preferences.setOverlayDeclined(false)
        assertEquals(false, withTimeout(WAIT_MILLIS) { preferences.overlayDeclined.first { !it } })
    }

    @Test
    fun aDeclineIsKeptWhenTheRecorderClosesStraightAfter() = runBlocking {
        val preferences = CapturePreferences(file)
        val recorder = CoroutineScope(Dispatchers.Unconfined + Job())

        recorder.launch { preferences.setOverlayDeclined(true) }
        recorder.cancel()

        assertEquals(true, withTimeout(WAIT_MILLIS) { preferences.overlayDeclined.first { it } })
    }

    private companion object {
        const val WAIT_MILLIS = 5_000L
    }
}
