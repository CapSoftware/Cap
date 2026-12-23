package so.cap.mobile.app

import android.content.Context
import androidx.core.content.edit
import so.cap.kit.PermissionMemory

class FirstRunPreferences(context: Context) {
    private val preferences =
        context.getSharedPreferences("so.cap.mobile.first-run", Context.MODE_PRIVATE)

    fun hasRecorded(): Boolean = preferences.getBoolean(RECORDED, false)

    fun setRecorded(recorded: Boolean) {
        preferences.edit { putBoolean(RECORDED, recorded) }
    }

    fun reset() {
        preferences.edit { clear() }
    }

    fun permissionMemory(permission: String): PermissionMemory {
        val saved = preferences.getString("$PERMISSION_MEMORY.$permission", null)
        return PermissionMemory.entries.firstOrNull { it.name == saved } ?: PermissionMemory.Fresh
    }

    fun setPermissionMemory(permission: String, memory: PermissionMemory) {
        preferences.edit { putString("$PERMISSION_MEMORY.$permission", memory.name) }
    }

    fun turnedDown(permission: String): Boolean =
        preferences.getBoolean("$TURNED_DOWN.$permission", false)

    fun turnDown(permission: String) {
        preferences.edit { putBoolean("$TURNED_DOWN.$permission", true) }
    }

    fun tileSettled(): Boolean = preferences.getBoolean(TILE_SETTLED, false)

    fun settleTile() {
        preferences.edit { putBoolean(TILE_SETTLED, true) }
    }

    fun hasSaid(what: String): Boolean = preferences.getBoolean("$SAID.$what", false)

    /** True the first time it is asked, for something worth saying once. */
    fun first(what: String): Boolean {
        val key = "$SAID.$what"
        if (preferences.getBoolean(key, false)) return false
        preferences.edit { putBoolean(key, true) }
        return true
    }

    private companion object {
        const val SAID = "said"
        const val TILE_SETTLED = "tile-settled"
        const val RECORDED = "completed"
        const val TURNED_DOWN = "turned-down"
        const val PERMISSION_MEMORY = "permission-memory"
    }
}
