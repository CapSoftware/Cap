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
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.flow.catch
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import so.cap.kit.BubbleSpot
import so.cap.kit.OverlaySide

class CapturePreferences(file: File) {
    private val store: DataStore<Preferences> =
        PreferenceDataStoreFactory.create(produceFile = { file })
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)

    suspend fun mode(): String? = read()[MODE]

    fun setMode(value: String) {
        scope.launch {
            try {
                store.edit { it[MODE] = value }
            } catch (_: IOException) {}
        }
    }

    suspend fun bubble(): BubbleSpot {
        val stored = read()
        val side =
            stored[BUBBLE_SIDE]?.let { saved ->
                OverlaySide.entries.firstOrNull { it.name == saved }
            } ?: return BubbleSpot.DEFAULT
        val along = stored[BUBBLE_ALONG] ?: return BubbleSpot.DEFAULT
        val size = stored[BUBBLE_SIZE] ?: return BubbleSpot.DEFAULT
        return BubbleSpot(side, along, size).held()
    }

    suspend fun setBubble(spot: BubbleSpot) {
        try {
            store.edit {
                it[BUBBLE_SIDE] = spot.side.name
                it[BUBBLE_ALONG] = spot.along
                it[BUBBLE_SIZE] = spot.size
            }
        } catch (_: IOException) {}
    }

    suspend fun overlayDeclined(): Boolean = read()[OVERLAY_DECLINED] == true

    suspend fun setOverlayDeclined(declined: Boolean) {
        try {
            store.edit { it[OVERLAY_DECLINED] = declined }
        } catch (_: IOException) {}
    }

    private suspend fun read(): Preferences =
        store.data
            .catch { failure ->
                if (failure is IOException) emit(emptyPreferences()) else throw failure
            }
            .first()

    private companion object {
        val MODE = stringPreferencesKey("capture.mode")
        val BUBBLE_SIDE = stringPreferencesKey("overlay.bubble.side")
        val BUBBLE_ALONG = doublePreferencesKey("overlay.bubble.along")
        val BUBBLE_SIZE = doublePreferencesKey("overlay.bubble.size")
        val OVERLAY_DECLINED = booleanPreferencesKey("overlay.declined")
    }
}
