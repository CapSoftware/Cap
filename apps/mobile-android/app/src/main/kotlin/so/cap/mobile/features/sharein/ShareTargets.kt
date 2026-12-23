package so.cap.mobile.features.sharein

import android.content.Context
import android.content.Intent
import android.content.pm.ShortcutInfo
import android.content.pm.ShortcutManager
import android.graphics.drawable.Icon
import android.os.Build
import androidx.annotation.RequiresApi
import so.cap.kit.Folder
import so.cap.mobile.MainActivity
import so.cap.mobile.R

private const val PREFIX = "folder-"
private const val CATEGORY = "so.cap.mobile.category.SHARE_TO_FOLDER"
private const val KEPT = 3

internal fun sharedFolderId(intent: Intent): String? =
    intent
        .getStringExtra(Intent.EXTRA_SHORTCUT_ID)
        ?.takeIf { it.startsWith(PREFIX) }
        ?.removePrefix(PREFIX)

internal fun rememberShareTarget(context: Context, folder: Folder) {
    // Older versions can't hide a share target from the launcher's own menu.
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) push(context, folder)
}

@RequiresApi(Build.VERSION_CODES.TIRAMISU)
private fun push(context: Context, folder: Folder) {
    val shortcuts = context.getSystemService(ShortcutManager::class.java)
    val id = PREFIX + folder.id
    val older =
        shortcuts.dynamicShortcuts
            .filter { it.id.startsWith(PREFIX) && it.id != id }
            .sortedByDescending { it.lastChangedTimestamp }
            .drop(KEPT - 1)
    if (older.isNotEmpty()) shortcuts.removeDynamicShortcuts(older.map { it.id })
    shortcuts.pushDynamicShortcut(
        ShortcutInfo.Builder(context, id)
            .setShortLabel(folder.name)
            .setIcon(Icon.createWithResource(context, R.mipmap.ic_shortcut_folder))
            .setCategories(setOf(CATEGORY))
            .setIntent(Intent(Intent.ACTION_MAIN, null, context, MainActivity::class.java))
            .setExcludedFromSurfaces(ShortcutInfo.SURFACE_LAUNCHER)
            .setRank(KEPT)
            .build()
    )
}
