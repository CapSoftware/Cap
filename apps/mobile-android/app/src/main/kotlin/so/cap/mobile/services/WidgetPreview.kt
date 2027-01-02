package so.cap.mobile.services

import android.appwidget.AppWidgetManager
import android.appwidget.AppWidgetProviderInfo
import android.content.ComponentName
import android.content.Context
import android.os.Build
import so.cap.kit.RecorderLaunchMode
import so.cap.mobile.app.LatestCaps
import so.cap.mobile.features.record.RecorderSurfaceState
import so.cap.mobile.features.record.RecorderSurfaceStatus

class WidgetPreview(
    private val context: Context,
    private val latest: LatestCaps,
    private val mode: () -> RecorderLaunchMode,
) {
    private var published: List<String>? = null

    suspend fun keepUp() {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.VANILLA_ICE_CREAM) return
        // Launchers build every widget of an app again when its preview changes, and those on
        // screen go blank meanwhile. Whoever has one already needs no preview.
        val widgets = AppWidgetManager.getInstance(context)
        val provider = ComponentName(context, RecorderWidgetProvider::class.java)
        if (widgets.getAppWidgetIds(provider).isNotEmpty()) return
        val caps = latest.pictured(ROWS)
        val now = caps.map { "${it.cap.id} ${it.cap.title} ${it.picture != null}" }
        if (caps.size < ROWS || now == published) return
        val views =
            RecorderWidget(context, idle(), caps, signedIn = true).views(widgetShape(WIDTH, HEIGHT))
        val accepted =
            widgets.setWidgetPreview(
                provider,
                AppWidgetProviderInfo.WIDGET_CATEGORY_HOME_SCREEN,
                views,
            )
        if (accepted) published = now
    }

    fun remove() {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.VANILLA_ICE_CREAM) return
        published = null
        AppWidgetManager.getInstance(context)
            .removeWidgetPreview(
                ComponentName(context, RecorderWidgetProvider::class.java),
                AppWidgetProviderInfo.WIDGET_CATEGORY_HOME_SCREEN,
            )
    }

    private fun idle() = RecorderSurfaceState(RecorderSurfaceStatus.Idle, mode(), active = null)

    private companion object {
        const val ROWS = 2
        const val WIDTH = 360f
        const val HEIGHT = 200f
    }
}
