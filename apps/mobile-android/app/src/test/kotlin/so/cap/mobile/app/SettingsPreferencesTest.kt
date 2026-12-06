package so.cap.mobile.app

import java.nio.file.Files
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test

class SettingsPreferencesTest {
    @Test
    fun defaultsMatchTheRecordingDefaultsDesign() = runBlocking {
        val settings = fresh()

        assertEquals(Appearance.System, settings.appearance.first())
        assertFalse(settings.shareUsageAnalytics.first())
        assertEquals(
            RecordingDefaults(quality = 1080, framesPerSecond = 60, countdownSeconds = 3),
            settings.recordingDefaults.first(),
        )
    }

    @Test
    fun recordingDefaultsPersistEveryChoice() = runBlocking {
        val file = file()
        val settings = SettingsPreferences(file)

        settings.setRecordingQuality(1440)
        settings.setRecordingFramesPerSecond(30)
        settings.setRecordingCountdownSeconds(10)
        settings.setRecordingCameraOn(false)
        settings.setRecordingMicrophoneOn(false)
        settings.setAppearance(Appearance.Dark)
        settings.setShareUsageAnalytics(true)

        val expected =
            RecordingDefaults(
                quality = 1440,
                framesPerSecond = 30,
                countdownSeconds = 10,
                cameraOn = false,
                microphoneOn = false,
            )
        settings.recordingDefaults.first { it == expected }
        settings.appearance.first { it == Appearance.Dark }
        settings.shareUsageAnalytics.first { it }

        assertTrue(file.exists())
    }

    @Test
    fun unsupportedChoicesAreRejectedBeforeWriting() = runBlocking {
        val settings = fresh()

        assertThrows(IllegalArgumentException::class.java) { settings.setRecordingQuality(2160) }
        assertThrows(IllegalArgumentException::class.java) {
            settings.setRecordingFramesPerSecond(24)
        }
        assertThrows(IllegalArgumentException::class.java) {
            settings.setRecordingCountdownSeconds(2)
        }
        assertEquals(RecordingDefaults(), settings.recordingDefaults.first())
    }

    private fun file() = Files.createTempFile("settings", ".preferences_pb").toFile()

    private fun fresh() = SettingsPreferences(file())
}
