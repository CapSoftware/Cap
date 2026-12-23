package so.cap.mobile.services

import android.app.StatusBarManager
import android.content.ComponentName
import android.content.Context
import android.graphics.drawable.Icon
import android.os.Build
import so.cap.mobile.R
import so.cap.mobile.app.FirstRunPreferences

fun offerTile(context: Context, firstRun: FirstRunPreferences) {
    if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU || firstRun.tileSettled()) return
    firstRun.settleTile()
    context.getSystemService(StatusBarManager::class.java).requestAddTileService(
        ComponentName(context, RecorderTileService::class.java),
        context.getString(R.string.tile_cap),
        Icon.createWithResource(context, R.drawable.ic_cap_tile),
        context.mainExecutor,
    ) {}
}
