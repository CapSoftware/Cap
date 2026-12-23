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

    @Test
    fun aVideoIsPickedUpWhereItWasLeftUntilItIsFinished() = runBlocking {
        val preferences = PlaybackPreferences(file)
        assertEquals(null, preferences.position("cap_a"))

        preferences.setPosition("cap_a", 42.5)
        preferences.setPosition("cap_b", 9.0)
        assertEquals(42.5, preferences.position("cap_a"))

        preferences.setPosition("cap_a", null)
        assertEquals(null, preferences.position("cap_a"))
        assertEquals(9.0, preferences.position("cap_b"))
    }

    @Test
    fun onlyTheLatestTwoHundredPositionsAreKept() = runBlocking {
        val preferences = PlaybackPreferences(file)

        repeat(201) { preferences.setPosition("cap_$it", it + 1.0) }

        assertEquals(null, preferences.position("cap_0"))
        assertEquals(2.0, preferences.position("cap_1"))
        assertEquals(201.0, preferences.position("cap_200"))
    }

    @Test
    fun signingOutForgetsPositionsButKeepsTheSpeed() = runBlocking {
        val preferences = PlaybackPreferences(file)
        preferences.setSpeed(1.5f)
        preferences.setPosition("cap_a", 42.5)

        preferences.forgetPositions()

        assertEquals(null, preferences.position("cap_a"))
        assertEquals(1.5f, preferences.speed())
    }
}
