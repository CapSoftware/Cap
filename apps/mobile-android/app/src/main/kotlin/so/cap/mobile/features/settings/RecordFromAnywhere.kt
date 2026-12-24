package so.cap.mobile.features.settings

import android.app.StatusBarManager
import android.appwidget.AppWidgetManager
import android.content.ComponentName
import android.content.Context
import android.graphics.drawable.Icon
import android.os.Build
import androidx.annotation.RequiresApi
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.lifecycle.compose.LifecycleResumeEffect
import so.cap.mobile.CapApplication
import so.cap.mobile.R
import so.cap.mobile.app.FirstRunPreferences
import so.cap.mobile.services.RecorderTileService
import so.cap.mobile.services.RecorderWidgetProvider

@Composable
internal fun RecordFromAnywhere() {
    val context = LocalContext.current
    val firstRun = (context.applicationContext as CapApplication).services.firstRun
    val widgets = remember(context) { AppWidgetManager.getInstance(context) }
    val widget = ComponentName(context, RecorderWidgetProvider::class.java)
    var tileAdded by remember { mutableStateOf(firstRun.hasTile()) }
    var widgetAdded by remember { mutableStateOf(widgets.getAppWidgetIds(widget).isNotEmpty()) }
    LifecycleResumeEffect(Unit) {
        tileAdded = firstRun.hasTile()
        widgetAdded = widgets.getAppWidgetIds(widget).isNotEmpty()
        onPauseOrDispose {}
    }
    val added = stringResource(R.string.anywhere_added)
    SettingsGroup(title = stringResource(R.string.anywhere_title)) {
        val asks = Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU
        SettingsRow(
            title = stringResource(R.string.anywhere_tile),
            detail =
                stringResource(
                    if (asks || tileAdded) R.string.anywhere_tile_detail
                    else R.string.anywhere_tile_by_hand
                ),
            value = added.takeIf { tileAdded },
            leavesApp = asks && !tileAdded,
            onClick =
                if (asks && !tileAdded) {
                    { askForTile(context, firstRun) { tileAdded = true } }
                } else {
                    null
                },
        )
        if (widgetAdded || widgets.isRequestPinAppWidgetSupported) {
            SettingsRow(
                title = stringResource(R.string.anywhere_widget),
                detail = stringResource(R.string.anywhere_widget_detail),
                value = added.takeIf { widgetAdded },
                leavesApp = !widgetAdded,
                onClick =
                    if (widgetAdded) null
                    else ({ widgets.requestPinAppWidget(widget, null, null) }),
            )
        }
    }
}

@RequiresApi(Build.VERSION_CODES.TIRAMISU)
private fun askForTile(context: Context, firstRun: FirstRunPreferences, onAdded: () -> Unit) {
    context.getSystemService(StatusBarManager::class.java).requestAddTileService(
        ComponentName(context, RecorderTileService::class.java),
        context.getString(R.string.tile_cap),
        Icon.createWithResource(context, R.drawable.ic_notification),
        context.mainExecutor,
    ) { answer ->
        if (
            answer == StatusBarManager.TILE_ADD_REQUEST_RESULT_TILE_ADDED ||
                answer == StatusBarManager.TILE_ADD_REQUEST_RESULT_TILE_ALREADY_ADDED
        ) {
            firstRun.setTile(true)
            onAdded()
        }
    }
}
