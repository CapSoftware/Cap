package so.cap.mobile.app

import kotlinx.coroutines.runBlocking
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
    fun anUnreadableFileReadsAsTheDefaults() = runBlocking {
        file.parentFile?.mkdirs()
        file.writeText("not a preferences file")
        val preferences = CapturePreferences(file)

        assertEquals(BubbleSpot.DEFAULT, preferences.bubble())
        assertEquals(false, preferences.overlayDeclined())
    }

    @Test
    fun decliningTheOverlayIsRememberedUntilItIsAllowed() = runBlocking {
        val preferences = CapturePreferences(file)
        assertEquals(false, preferences.overlayDeclined())

        preferences.setOverlayDeclined(true)
        assertEquals(true, preferences.overlayDeclined())

        preferences.setOverlayDeclined(false)
        assertEquals(false, preferences.overlayDeclined())
    }
}
