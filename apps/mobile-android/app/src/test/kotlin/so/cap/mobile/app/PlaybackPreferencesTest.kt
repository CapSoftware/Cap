package so.cap.mobile.app

import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

class PlaybackPreferencesTest {
    @get:Rule val folder = TemporaryFolder()

    private val file by lazy { folder.root.resolve("datastore/playback.preferences_pb") }

    @Test
    fun theSpeedStartsAtNormal() = runBlocking {
        assertEquals(1f, PlaybackPreferences(file).speed())
    }

    @Test
    fun aChosenSpeedIsRemembered() = runBlocking {
        val preferences = PlaybackPreferences(file)

        preferences.setSpeed(1.75f)

        assertEquals(1.75f, preferences.speed())
        assertEquals(true, file.exists())
    }

    @Test
    fun aStoredSpeedSnapsToTheNearestOffered() = runBlocking {
        val preferences = PlaybackPreferences(file)

        preferences.setSpeed(1.3f)

        assertEquals(1.2f, preferences.speed())
    }

    @Test
    fun anUnreadableFileReadsAsNormalSpeed() = runBlocking {
        file.parentFile?.mkdirs()
        file.writeText("not a preferences file")

        assertEquals(1f, PlaybackPreferences(file).speed())
    }

    @Test
    fun captionsStartOnAndRememberBeingTurnedOff() = runBlocking {
        val preferences = PlaybackPreferences(file)
        assertEquals(true, preferences.captionsEnabled())

        preferences.setCaptionsEnabled(false)

        assertEquals(false, preferences.captionsEnabled())
    }
}
