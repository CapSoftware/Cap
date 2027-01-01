package so.cap.mobile.app

import androidx.datastore.core.DataStore
import androidx.datastore.preferences.core.PreferenceDataStoreFactory
import androidx.datastore.preferences.core.Preferences
import androidx.datastore.preferences.core.edit
import androidx.datastore.preferences.core.emptyPreferences
import androidx.datastore.preferences.core.stringPreferencesKey
import java.io.File
import java.io.IOException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.catch
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.launch

data class CaptureSelection(val mode: String?, val instantMode: String?)

class CapturePreferences(file: File) {
    private val store: DataStore<Preferences> =
        PreferenceDataStoreFactory.create(produceFile = { file })
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)

    val selectionUpdates: Flow<CaptureSelection> =
        store.data
            .catch { failure ->
                if (failure is IOException) emit(emptyPreferences()) else throw failure
            }
            .map { CaptureSelection(it[MODE], it[INSTANT_MODE]) }

    suspend fun selection(): CaptureSelection = selectionUpdates.first()

    suspend fun mode(): String? = selection().mode

    suspend fun instantMode(): String? = selection().instantMode

    fun setMode(value: String) {
        scope.launch {
            try {
                store.edit { it[MODE] = value }
            } catch (_: IOException) {}
        }
    }

    fun setInstantMode(value: String) {
        scope.launch {
            try {
                store.edit { it[INSTANT_MODE] = value }
            } catch (_: IOException) {}
        }
    }

    suspend fun reset() {
        try {
            store.edit { it.clear() }
        } catch (_: IOException) {}
    }

    private companion object {
        val MODE = stringPreferencesKey("capture.mode")
        val INSTANT_MODE = stringPreferencesKey("capture.instantMode")
    }
}
