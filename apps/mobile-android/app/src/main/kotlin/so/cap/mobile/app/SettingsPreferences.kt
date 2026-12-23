package so.cap.mobile.app

import androidx.datastore.core.DataStore
import androidx.datastore.preferences.core.PreferenceDataStoreFactory
import androidx.datastore.preferences.core.Preferences
import androidx.datastore.preferences.core.booleanPreferencesKey
import androidx.datastore.preferences.core.edit
import androidx.datastore.preferences.core.emptyPreferences
import androidx.datastore.preferences.core.intPreferencesKey
import androidx.datastore.preferences.core.stringPreferencesKey
import java.io.File
import java.io.IOException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.SharingStarted
import kotlinx.coroutines.flow.catch
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.flow.stateIn
import kotlinx.coroutines.launch

enum class Appearance {
    System,
    Light,
    Dark,
}

data class RecordingDefaults(
    val quality: Int = 1080,
    val framesPerSecond: Int = 60,
    val countdownSeconds: Int = 3,
    val cameraOn: Boolean = true,
    val microphoneOn: Boolean = true,
) {
    init {
        require(quality in QUALITIES) { "Unsupported recording quality $quality" }
        require(framesPerSecond in FRAME_RATES) { "Unsupported frame rate $framesPerSecond" }
        require(countdownSeconds in COUNTDOWNS) { "Unsupported countdown $countdownSeconds" }
    }

    companion object {
        val QUALITIES = listOf(720, 1080, 1440)
        val FRAME_RATES = listOf(30, 60)
        val COUNTDOWNS = listOf(0, 3, 5, 10)
    }
}

class SettingsPreferences(file: File) {
    private val store: DataStore<Preferences> =
        PreferenceDataStoreFactory.create(produceFile = { file })
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private val data: Flow<Preferences> =
        store.data.catch { failure ->
            if (failure is IOException) emit(emptyPreferences()) else throw failure
        }

    private val latest = data.stateIn(scope, SharingStarted.Eagerly, null)

    val appearance: Flow<Appearance> = data.map { it.appearance() }

    /** What is saved, or null while the file is still being read. */
    val loadedAppearance: Appearance?
        get() = latest.value?.appearance()

    val loadedRecordingDefaults: RecordingDefaults?
        get() = latest.value?.recordingDefaults()

    val shareUsageAnalytics: Flow<Boolean> = data.map { it[SHARE_USAGE_ANALYTICS] ?: false }

    val quietWhileRecording: Flow<Boolean> = data.map { it[RECORDING_QUIET] ?: false }

    val recordingDefaults: Flow<RecordingDefaults> = data.map { it.recordingDefaults() }

    suspend fun recordingDefaults(): RecordingDefaults = data.first().recordingDefaults()

    suspend fun quietWhileRecording(): Boolean = quietWhileRecording.first()

    fun setAppearance(value: Appearance) {
        write { it[APPEARANCE] = value.name }
    }

    fun setShareUsageAnalytics(value: Boolean) {
        write { it[SHARE_USAGE_ANALYTICS] = value }
    }

    fun setRecordingQuality(value: Int) {
        require(value in RecordingDefaults.QUALITIES)
        write { it[RECORDING_QUALITY] = value }
    }

    fun setRecordingFramesPerSecond(value: Int) {
        require(value in RecordingDefaults.FRAME_RATES)
        write { it[RECORDING_FPS] = value }
    }

    fun setRecordingCountdownSeconds(value: Int) {
        require(value in RecordingDefaults.COUNTDOWNS)
        write { it[RECORDING_COUNTDOWN] = value }
    }

    fun setRecordingCameraOn(value: Boolean) {
        write { it[RECORDING_CAMERA] = value }
    }

    fun setRecordingMicrophoneOn(value: Boolean) {
        write { it[RECORDING_MICROPHONE] = value }
    }

    fun setQuietWhileRecording(value: Boolean) {
        write { it[RECORDING_QUIET] = value }
    }

    private fun write(change: (androidx.datastore.preferences.core.MutablePreferences) -> Unit) {
        scope.launch {
            try {
                store.edit(change)
            } catch (_: IOException) {}
        }
    }

    private fun Preferences.appearance() =
        Appearance.entries.firstOrNull { it.name == this[APPEARANCE] } ?: Appearance.System

    private fun Preferences.recordingDefaults() =
        RecordingDefaults(
            quality = this[RECORDING_QUALITY] ?: 1080,
            framesPerSecond = this[RECORDING_FPS] ?: 60,
            countdownSeconds = this[RECORDING_COUNTDOWN] ?: 3,
            cameraOn = this[RECORDING_CAMERA] ?: true,
            microphoneOn = this[RECORDING_MICROPHONE] ?: true,
        )

    private companion object {
        val APPEARANCE = stringPreferencesKey("settings.appearance")
        val SHARE_USAGE_ANALYTICS = booleanPreferencesKey("settings.share-usage-analytics")
        val RECORDING_QUALITY = intPreferencesKey("recording.quality")
        val RECORDING_FPS = intPreferencesKey("recording.fps")
        val RECORDING_COUNTDOWN = intPreferencesKey("recording.countdown")
        val RECORDING_CAMERA = booleanPreferencesKey("recording.camera")
        val RECORDING_MICROPHONE = booleanPreferencesKey("recording.microphone")
        val RECORDING_QUIET = booleanPreferencesKey("recording.quiet")
    }
}
