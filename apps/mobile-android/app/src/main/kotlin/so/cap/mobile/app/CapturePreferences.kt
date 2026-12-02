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
import kotlinx.coroutines.flow.catch
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch

class CapturePreferences(file: File) {
    private val store: DataStore<Preferences> =
        PreferenceDataStoreFactory.create(produceFile = { file })
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)

    suspend fun mode(): String? =
        store.data
            .catch { failure ->
                if (failure is IOException) emit(emptyPreferences()) else throw failure
            }
            .first()[MODE]

    fun setMode(value: String) {
        scope.launch {
            try {
                store.edit { it[MODE] = value }
            } catch (_: IOException) {}
        }
    }

    private companion object {
        val MODE = stringPreferencesKey("capture.mode")
    }
}
