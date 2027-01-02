package so.cap.mobile.services

import android.appwidget.AppWidgetManager
import android.appwidget.AppWidgetProvider
import android.content.ComponentName
import android.content.Context
import android.os.Build
import android.os.Bundle
import android.util.SizeF
import android.widget.RemoteViews
import androidx.core.os.BundleCompat
import kotlin.time.Duration.Companion.seconds
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withTimeoutOrNull
import so.cap.mobile.CapApplication
import so.cap.mobile.app.AppServices

class RecorderWidgetProvider : AppWidgetProvider() {
    override fun onUpdate(
        context: Context,
        appWidgetManager: AppWidgetManager,
        appWidgetIds: IntArray,
    ) =
        redrawing(context) { services ->
            WidgetHold.take(services.workManager)
            if (capsShown(context) > 0) {
                withTimeoutOrNull(REFRESH_LIMIT) { services.latestCaps.refresh() }
                redraw(context, services)
            }
        }

    override fun onDisabled(context: Context) {
        WidgetHold.drop((context.applicationContext as CapApplication).services.workManager)
    }

    override fun onAppWidgetOptionsChanged(
        context: Context,
        appWidgetManager: AppWidgetManager,
        appWidgetId: Int,
        newOptions: Bundle,
    ) = redrawing(context) {}

    private fun redrawing(context: Context, then: suspend (AppServices) -> Unit) {
        val services = (context.applicationContext as CapApplication).services
        val pending = goAsync()
        CoroutineScope(Dispatchers.Default).launch {
            try {
                redraw(context, services)
                then(services)
            } finally {
                pending.finish()
            }
        }
    }

    companion object {
        private val REFRESH_LIMIT = 8.seconds
        private val drawing = Mutex()

        suspend fun redraw(context: Context, services: AppServices) {
            val manager = AppWidgetManager.getInstance(context)
            val ids = placed(context, manager)
            if (ids.isEmpty()) return
            services.latestCaps.restore()
            drawing.withLock {
                val widget =
                    RecorderWidget(
                        context,
                        services.recorderSurfaces.state.value,
                        services.latestCaps.shown.orEmpty(),
                        services.latestCaps.signedIn,
                    )
                for (id in ids) {
                    manager.updateAppWidget(id, views(widget, manager.getAppWidgetOptions(id)))
                }
            }
        }

        fun capsShown(context: Context): Int {
            val manager = AppWidgetManager.getInstance(context)
            return placed(context, manager).maxOfOrNull { id ->
                sizes(manager.getAppWidgetOptions(id)).maxOf {
                    widgetShape(it.width, it.height).caps
                }
            } ?: 0
        }

        private fun placed(context: Context, manager: AppWidgetManager): IntArray =
            manager.getAppWidgetIds(ComponentName(context, RecorderWidgetProvider::class.java))

        private fun views(widget: RecorderWidget, options: Bundle): RemoteViews {
            val sizes = sizes(options)
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                return RemoteViews(
                    sizes.associateWith { widget.views(widgetShape(it.width, it.height)) }
                )
            }
            val (portrait, landscape) = sizes.map { widget.views(widgetShape(it.width, it.height)) }
            return RemoteViews(landscape, portrait)
        }

        private fun sizes(options: Bundle): List<SizeF> {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                BundleCompat.getParcelableArrayList(
                        options,
                        AppWidgetManager.OPTION_APPWIDGET_SIZES,
                        SizeF::class.java,
                    )
                    ?.takeIf { it.isNotEmpty() }
                    ?.let {
                        return it
                    }
            }
            fun side(key: String, fallback: Int) =
                options.getInt(key).takeIf { it > 0 }?.toFloat() ?: fallback.toFloat()
            return listOf(
                SizeF(
                    side(AppWidgetManager.OPTION_APPWIDGET_MIN_WIDTH, USUAL_WIDTH),
                    side(AppWidgetManager.OPTION_APPWIDGET_MAX_HEIGHT, USUAL_HEIGHT),
                ),
                SizeF(
                    side(AppWidgetManager.OPTION_APPWIDGET_MAX_WIDTH, USUAL_WIDTH),
                    side(AppWidgetManager.OPTION_APPWIDGET_MIN_HEIGHT, USUAL_HEIGHT),
                ),
            )
        }

        private const val USUAL_WIDTH = 320
        private const val USUAL_HEIGHT = 190
    }
}
