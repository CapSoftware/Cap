package so.cap.mobile.app

import android.content.Context
import android.content.Intent
import android.content.pm.ShortcutInfo
import android.content.pm.ShortcutManager
import android.graphics.Bitmap
import android.graphics.drawable.Icon
import androidx.core.net.toUri
import kotlin.math.min
import so.cap.kit.CapId
import so.cap.kit.CapSummary
import so.cap.mobile.MainActivity
import so.cap.mobile.R

private const val ID = "latest"

internal fun publishLatestCap(context: Context, cap: CapSummary, cover: Bitmap?) {
    val id = CapId.parse(cap.id) ?: return
    val icon =
        if (cover == null) Icon.createWithResource(context, R.mipmap.ic_launcher)
        else Icon.createWithAdaptiveBitmap(cover.square())
    val title = cap.title.ifBlank { context.getString(R.string.shortcut_latest) }
    context
        .getSystemService(ShortcutManager::class.java)
        .addDynamicShortcuts(
            listOf(
                ShortcutInfo.Builder(context, ID)
                    .setShortLabel(title)
                    .setLongLabel(title)
                    .setIcon(icon)
                    .setIntent(
                        Intent(
                            Intent.ACTION_VIEW,
                            capLink(id).toUri(),
                            context,
                            MainActivity::class.java,
                        )
                    )
                    .build()
            )
        )
}

internal fun forgetShortcuts(context: Context) {
    context.getSystemService(ShortcutManager::class.java).removeAllDynamicShortcuts()
}

private fun Bitmap.square(): Bitmap {
    val side = min(width, height)
    return Bitmap.createBitmap(this, (width - side) / 2, 0, side, side)
}
