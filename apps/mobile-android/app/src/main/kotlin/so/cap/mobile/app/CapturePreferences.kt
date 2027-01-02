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
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.SharingStarted
import kotlinx.coroutines.flow.catch
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.flow.stateIn
import kotlinx.coroutines.launch
import so.cap.kit.BubbleSpot
import so.cap.kit.DockSpot
import so.cap.kit.InkChoice
import so.cap.kit.InkColour
import so.cap.kit.InkTool
import so.cap.kit.OverlaySide

data class CaptureSelection(
    val mode: String?,
    val instantMode: String?,
    val oneApp: Boolean = false,
)

class CapturePreferences(file: File) {
    private val store: DataStore<Preferences> =
        PreferenceDataStoreFactory.create(produceFile = { file })
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private val data: Flow<Preferences> =
        store.data.catch { failure ->
            if (failure is IOException) emit(emptyPreferences()) else throw failure
        }

    val overlayDeclined: Flow<Boolean>
        get() = data.map { it[OVERLAY_DECLINED] == true }

    val selectionUpdates: Flow<CaptureSelection> = data.map {
        CaptureSelection(it[MODE], it[INSTANT_MODE], it[ONE_APP] == true)
    }

    private val latest = selectionUpdates.stateIn(scope, SharingStarted.Eagerly, null)

    /** What is saved, or null while the file is still being read. */
    val loadedSelection: CaptureSelection?
        get() = latest.value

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

    fun setOneApp(value: Boolean) {
        scope.launch {
            try {
                store.edit { it[ONE_APP] = value }
            } catch (_: IOException) {}
        }
    }

    suspend fun bubble(): BubbleSpot = keptBubble() ?: BubbleSpot.DEFAULT

    suspend fun keptBubble(): BubbleSpot? {
        val stored = read()
        val side =
            stored[BUBBLE_SIDE]?.let { saved ->
                OverlaySide.entries.firstOrNull { it.name == saved }
            } ?: return null
        val along = stored[BUBBLE_ALONG] ?: return null
        val size = stored[BUBBLE_SIZE] ?: return null
        return BubbleSpot(side, along, size).held()
    }

    suspend fun bubbleRound(): Boolean = read()[BUBBLE_ROUND] != false

    suspend fun setBubble(spot: BubbleSpot, round: Boolean = true) {
        try {
            store.edit {
                it[BUBBLE_ROUND] = round
                it[BUBBLE_SIDE] = spot.side.name
                it[BUBBLE_ALONG] = spot.along
                it[BUBBLE_SIZE] = spot.size
            }
        } catch (_: IOException) {}
    }

    suspend fun dock(): DockSpot {
        val stored = read()
        val side =
            stored[DOCK_SIDE]?.let { saved ->
                OverlaySide.entries.firstOrNull { it.name == saved }
            } ?: return DockSpot.DEFAULT
        return DockSpot(side, stored[DOCK_ALONG] ?: return DockSpot.DEFAULT).held()
    }

    suspend fun setDock(spot: DockSpot) {
        try {
            store.edit {
                it[DOCK_SIDE] = spot.side.name
                it[DOCK_ALONG] = spot.along
            }
        } catch (_: IOException) {}
    }

    suspend fun ink(): InkChoice {
        val stored = read()
        return InkChoice(
            InkTool.entries.firstOrNull { it.name == stored[INK_TOOL] } ?: InkTool.PEN,
            InkColour.entries.firstOrNull { it.name == stored[INK_COLOUR] } ?: InkColour.BLUE,
            stored[INK_FADES] != false,
        )
    }

    suspend fun setInk(choice: InkChoice) {
        try {
            store.edit {
                it[INK_TOOL] = choice.tool.name
                it[INK_COLOUR] = choice.colour.name
                it[INK_FADES] = choice.fades
            }
        } catch (_: IOException) {}
    }

    fun setOverlayDeclined(declined: Boolean) {
        scope.launch {
            try {
                store.edit { it[OVERLAY_DECLINED] = declined }
            } catch (_: IOException) {}
        }
    }

    suspend fun reset() {
        try {
            store.edit { it.clear() }
        } catch (_: IOException) {}
    }

    private suspend fun read(): Preferences = data.first()

    private companion object {
        val MODE = stringPreferencesKey("capture.mode")
        val INSTANT_MODE = stringPreferencesKey("capture.instantMode")
        val ONE_APP = booleanPreferencesKey("capture.oneApp")
        val BUBBLE_SIDE = stringPreferencesKey("overlay.bubble.side")
        val BUBBLE_ALONG = doublePreferencesKey("overlay.bubble.along")
        val BUBBLE_SIZE = doublePreferencesKey("overlay.bubble.size")
        val BUBBLE_ROUND = booleanPreferencesKey("overlay.bubble.round")
        val DOCK_SIDE = stringPreferencesKey("overlay.dock.side")
        val DOCK_ALONG = doublePreferencesKey("overlay.dock.along")
        val INK_TOOL = stringPreferencesKey("overlay.ink.tool")
        val INK_COLOUR = stringPreferencesKey("overlay.ink.colour")
        val INK_FADES = booleanPreferencesKey("overlay.ink.fades")
        val OVERLAY_DECLINED = booleanPreferencesKey("overlay.declined")
    }
}
