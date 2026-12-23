package so.cap.mobile.app

import android.content.Context
import androidx.core.content.edit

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

    fun permissionAsked(permission: String): Boolean =
        preferences.getBoolean("$PERMISSION_ASKED.$permission", false)

    fun setPermissionAsked(permission: String) {
        preferences.edit { putBoolean("$PERMISSION_ASKED.$permission", true) }
    }

    fun tileSettled(): Boolean = preferences.getBoolean(TILE_SETTLED, false)

    fun settleTile() {
        preferences.edit { putBoolean(TILE_SETTLED, true) }
    }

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
        const val COMPLETED = "completed"
        const val PERMISSION_ASKED = "permission-asked"
    }
}
