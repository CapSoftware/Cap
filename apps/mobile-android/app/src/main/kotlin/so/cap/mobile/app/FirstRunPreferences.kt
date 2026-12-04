package so.cap.mobile.app

import android.content.Context

class FirstRunPreferences(context: Context) {
    private val preferences =
        context.getSharedPreferences("so.cap.mobile.first-run", Context.MODE_PRIVATE)

    fun completed(): Boolean = preferences.getBoolean(COMPLETED, false)

    fun setCompleted(completed: Boolean) {
        preferences.edit().putBoolean(COMPLETED, completed).apply()
    }

    fun permissionAsked(permission: String): Boolean =
        preferences.getBoolean("$PERMISSION_ASKED.$permission", false)

    fun setPermissionAsked(permission: String) {
        preferences.edit().putBoolean("$PERMISSION_ASKED.$permission", true).apply()
    }

    private companion object {
        const val COMPLETED = "completed"
        const val PERMISSION_ASKED = "permission-asked"
    }
}
