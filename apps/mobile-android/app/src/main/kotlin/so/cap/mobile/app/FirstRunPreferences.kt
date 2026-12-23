package so.cap.mobile.app

import android.content.Context
import androidx.core.content.edit
import so.cap.kit.PermissionMemory

class FirstRunPreferences(context: Context) {
    private val preferences =
        context.getSharedPreferences("so.cap.mobile.first-run", Context.MODE_PRIVATE)

    fun completed(): Boolean = preferences.getBoolean(COMPLETED, false)

    fun setCompleted(completed: Boolean) {
        preferences.edit { putBoolean(COMPLETED, completed) }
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

    fun tileSettled(): Boolean = preferences.getBoolean(TILE_SETTLED, false)

    fun settleTile() {
        preferences.edit { putBoolean(TILE_SETTLED, true) }
    }

    private companion object {
        const val TILE_SETTLED = "tile-settled"
        const val COMPLETED = "completed"
        const val PERMISSION_MEMORY = "permission-memory"
    }
}
