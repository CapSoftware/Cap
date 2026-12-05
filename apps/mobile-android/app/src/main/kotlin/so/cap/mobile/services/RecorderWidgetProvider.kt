package so.cap.mobile.services

import android.app.PendingIntent
import android.appwidget.AppWidgetManager
import android.appwidget.AppWidgetProvider
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.os.Build
import android.widget.RemoteViews
import androidx.core.content.ContextCompat
import androidx.core.net.toUri
import so.cap.kit.DeepLink
import so.cap.kit.RecorderLaunchMode
import so.cap.mobile.CapApplication
import so.cap.mobile.MainActivity
import so.cap.mobile.R
import so.cap.mobile.features.record.RecorderSurfaceState
import so.cap.mobile.features.record.RecorderSurfaceStatus
import so.cap.mobile.features.record.recorderLaunchMode
import so.cap.mobile.features.record.recordingClock

class RecorderWidgetProvider : AppWidgetProvider() {
    override fun onReceive(context: Context, intent: Intent) {
        if (intent.action == ACTION_CHOOSE_MODE) {
            intent
                .getStringExtra(EXTRA_MODE)
                ?.let(::recorderLaunchMode)
                ?.takeIf(RecorderSurfaceAvailability::available)
                ?.let { mode ->
                    val services = (context.applicationContext as CapApplication).services
                    services.capture.setMode(mode.name)
                    services.recorderSurfaces.start()
                }
            return
        }
        super.onReceive(context, intent)
    }

    override fun onUpdate(
        context: Context,
        appWidgetManager: AppWidgetManager,
        appWidgetIds: IntArray,
    ) {
        val state =
            (context.applicationContext as CapApplication).services.recorderSurfaces.state.value
        for (id in appWidgetIds) appWidgetManager.updateAppWidget(id, views(context, state))
    }

    companion object {
        private const val ACTION_CHOOSE_MODE = "so.cap.mobile.action.CHOOSE_RECORDER_MODE"
        private const val EXTRA_MODE = "mode"

        fun updateAll(context: Context, state: RecorderSurfaceState) {
            val manager = AppWidgetManager.getInstance(context)
            val ids =
                manager.getAppWidgetIds(ComponentName(context, RecorderWidgetProvider::class.java))
            if (ids.isEmpty()) return
            val views = views(context, state)
            for (id in ids) manager.partiallyUpdateAppWidget(id, views)
        }

        private fun views(context: Context, state: RecorderSurfaceState): RemoteViews {
            val views = RemoteViews(context.packageName, R.layout.widget_recorder)
            val now = System.currentTimeMillis()
            val status =
                when (state.status) {
                    RecorderSurfaceStatus.Idle -> context.getString(R.string.widget_ready)
                    RecorderSurfaceStatus.Live -> context.getString(R.string.widget_recording)
                    RecorderSurfaceStatus.Paused -> context.getString(R.string.widget_paused)
                }
            views.setTextViewText(R.id.widget_state, status)
            views.setTextViewText(
                R.id.widget_clock,
                recordingClock(state.elapsedMillis(now) / 1000),
            )
            views.setTextViewText(
                R.id.widget_mode,
                context.getString(
                    when (state.mode) {
                        RecorderLaunchMode.INSTANT -> R.string.surface_mode_instant
                        RecorderLaunchMode.STUDIO -> R.string.surface_mode_studio
                        RecorderLaunchMode.SCREENSHOT -> R.string.surface_mode_screenshot
                    }
                ),
            )
            for (mode in RecorderLaunchMode.entries) {
                val id =
                    when (mode) {
                        RecorderLaunchMode.INSTANT -> R.id.widget_mode_instant
                        RecorderLaunchMode.STUDIO -> R.id.widget_mode_studio
                        RecorderLaunchMode.SCREENSHOT -> R.id.widget_mode_screenshot
                    }
                val color =
                    if (state.mode == mode) R.color.widget_text else R.color.widget_text_secondary
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                    views.setColor(id, "setTextColor", color)
                } else {
                    views.setTextColor(id, ContextCompat.getColor(context, color))
                }
                val enabled = RecorderSurfaceAvailability.available(mode)
                views.setFloat(id, "setAlpha", if (enabled) 1f else 0.35f)
                if (enabled) views.setOnClickPendingIntent(id, chooseIntent(context, mode))
            }
            views.setOnClickPendingIntent(
                R.id.widget_record,
                recorderIntent(context, mode = null, start = true, request = 0),
            )
            views.setOnClickPendingIntent(
                R.id.widget_instant,
                recorderIntent(context, RecorderLaunchMode.INSTANT, start = true, request = 1),
            )
            val screenshots = RecorderSurfaceAvailability.available(RecorderLaunchMode.SCREENSHOT)
            views.setFloat(R.id.widget_screenshot, "setAlpha", if (screenshots) 1f else 0.35f)
            if (screenshots) {
                views.setOnClickPendingIntent(
                    R.id.widget_screenshot,
                    recorderIntent(
                        context,
                        RecorderLaunchMode.SCREENSHOT,
                        start = true,
                        request = 2,
                    ),
                )
            }
            views.setOnClickPendingIntent(
                R.id.widget_root,
                recorderIntent(context, mode = null, start = false, request = 3),
            )
            return views
        }

        private fun chooseIntent(context: Context, mode: RecorderLaunchMode): PendingIntent {
            val intent =
                Intent(context, RecorderWidgetProvider::class.java)
                    .setAction(ACTION_CHOOSE_MODE)
                    .putExtra(EXTRA_MODE, mode.name)
            return PendingIntent.getBroadcast(
                context,
                mode.ordinal + 10,
                intent,
                PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
            )
        }

        private fun recorderIntent(
            context: Context,
            mode: RecorderLaunchMode?,
            start: Boolean,
            request: Int,
        ): PendingIntent {
            val intent =
                Intent(
                        Intent.ACTION_VIEW,
                        DeepLink.recorderUrl(mode, start).toUri(),
                        context,
                        if (start) RecorderStartActivity::class.java else MainActivity::class.java,
                    )
                    .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TOP)
            return PendingIntent.getActivity(
                context,
                request,
                intent,
                PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
            )
        }
    }
}
