package so.cap.mobile.app

import androidx.datastore.core.DataStore
import androidx.datastore.preferences.core.PreferenceDataStoreFactory
import androidx.datastore.preferences.core.Preferences
import androidx.datastore.preferences.core.booleanPreferencesKey
import androidx.datastore.preferences.core.doublePreferencesKey
import androidx.datastore.preferences.core.edit
import androidx.datastore.preferences.core.emptyPreferences
import androidx.datastore.preferences.core.stringPreferencesKey
import java.io.File
import java.io.IOException
import kotlinx.coroutines.flow.catch
import kotlinx.coroutines.flow.first
import so.cap.kit.CapViewer

class PlaybackPreferences(file: File) {
    private val store: DataStore<Preferences> =
        PreferenceDataStoreFactory.create(produceFile = { file })

    private suspend fun current(): Preferences =
        store.data
            .catch { failure ->
                if (failure is IOException) emit(emptyPreferences()) else throw failure
            }
            .first()

    suspend fun speed(): Float = current()[SPEED]?.let(CapViewer::nearestSpeed) ?: 1f

    suspend fun setSpeed(value: Float) {
        try {
            store.edit { it[SPEED] = value.toDouble() }
        } catch (_: IOException) {}
    }

    suspend fun captionsEnabled(): Boolean = current()[CAPTIONS] ?: true

    suspend fun setCaptionsEnabled(value: Boolean) {
        try {
            store.edit { it[CAPTIONS] = value }
        } catch (_: IOException) {}
    }

    suspend fun position(id: String): Double? = positions(current())[id]

    suspend fun setPosition(id: String, seconds: Double?) {
        try {
            store.edit { saved ->
                val others = positions(saved) - id
                val all = if (seconds == null) others else others + (id to seconds)
                saved[POSITIONS] =
                    all.entries.toList().takeLast(MAX_POSITIONS).joinToString("\n") {
                        "${it.key} ${it.value}"
                    }
            }
        } catch (_: IOException) {}
    }

    suspend fun forgetPositions() {
        try {
            store.edit { it.remove(POSITIONS) }
        } catch (_: IOException) {}
    }

    private fun positions(saved: Preferences): Map<String, Double> = buildMap {
        for (line in saved[POSITIONS].orEmpty().lineSequence()) {
            val seconds = line.substringAfterLast(' ').toDoubleOrNull() ?: continue
            put(line.substringBeforeLast(' '), seconds)
        }
    }

    private companion object {
        const val MAX_POSITIONS = 200
        val POSITIONS = stringPreferencesKey("playback.positions")
        val SPEED = doublePreferencesKey("playback.speed")
        val CAPTIONS = booleanPreferencesKey("captions.enabled")
    }
}
