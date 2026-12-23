package so.cap.mobile.services

import android.app.PendingIntent
import android.appwidget.AppWidgetManager
import android.appwidget.AppWidgetProvider
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.os.Build
import android.os.Bundle
import android.util.SizeF
import android.view.View
import android.widget.RemoteViews
import androidx.core.net.toUri
import so.cap.kit.DeepLink
import so.cap.kit.RecorderLaunchMode
import so.cap.mobile.CapApplication
import so.cap.mobile.MainActivity
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapIcons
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
        render(context, state, appWidgetManager, appWidgetIds)
    }

    override fun onAppWidgetOptionsChanged(
        context: Context,
        appWidgetManager: AppWidgetManager,
        appWidgetId: Int,
        newOptions: Bundle,
    ) {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.S) {
            onUpdate(context, appWidgetManager, intArrayOf(appWidgetId))
        }
    }

    companion object {
        private const val ACTION_CHOOSE_MODE = "so.cap.mobile.action.CHOOSE_RECORDER_MODE"
        private const val EXTRA_MODE = "mode"
        private const val MODE_HEIGHT = 152
        private const val SHORTCUT_HEIGHT = 216

        fun updateAll(context: Context, state: RecorderSurfaceState) {
            val manager = AppWidgetManager.getInstance(context)
            val ids =
                manager.getAppWidgetIds(ComponentName(context, RecorderWidgetProvider::class.java))
            if (ids.isNotEmpty()) render(context, state, manager, ids)
        }

        private fun render(
            context: Context,
            state: RecorderSurfaceState,
            manager: AppWidgetManager,
            ids: IntArray,
        ) {
            if (state.status != RecorderSurfaceStatus.Idle) {
                manager.updateAppWidget(ids, views(context, state, 80))
            } else if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                val layouts =
                    listOf(80, MODE_HEIGHT, SHORTCUT_HEIGHT).associate { height ->
                        SizeF(250f, height.toFloat()) to views(context, state, height)
                    }
                manager.updateAppWidget(ids, RemoteViews(layouts))
            } else {
                for (id in ids) {
                    val options = manager.getAppWidgetOptions(id)
                    val min =
                        options.getInt(AppWidgetManager.OPTION_APPWIDGET_MIN_HEIGHT, MODE_HEIGHT)
                    val max = options.getInt(AppWidgetManager.OPTION_APPWIDGET_MAX_HEIGHT, min)
                    manager.updateAppWidget(
                        id,
                        RemoteViews(views(context, state, min), views(context, state, max)),
                    )
                }
            }
        }

        internal fun views(
            context: Context,
            state: RecorderSurfaceState,
            height: Int,
        ): RemoteViews {
            val views = RemoteViews(context.packageName, R.layout.widget_recorder)
            val idle = state.status == RecorderSurfaceStatus.Idle
            val open = recorderIntent(context, mode = null, start = false, request = 3)
            views.setOnClickPendingIntent(R.id.widget_root, open)
            views.setViewVisibility(R.id.widget_title, if (idle) View.VISIBLE else View.GONE)
            views.setViewVisibility(R.id.widget_progress, if (idle) View.GONE else View.VISIBLE)
            views.setViewVisibility(
                R.id.widget_modes,
                if (idle && height >= MODE_HEIGHT) View.VISIBLE else View.GONE,
            )
            views.setViewVisibility(
                R.id.widget_shortcuts,
                if (idle && height >= SHORTCUT_HEIGHT) View.VISIBLE else View.GONE,
            )
            if (!idle) {
                views.setTextViewText(
                    R.id.widget_state,
                    context.getString(
                        if (state.status == RecorderSurfaceStatus.Paused) R.string.widget_paused
                        else R.string.widget_recording
                    ),
                )
                views.setTextViewText(
                    R.id.widget_clock,
                    recordingClock(state.elapsedMillis(System.currentTimeMillis()) / 1000),
                )
                views.setImageViewResource(R.id.widget_record, CapIcons.External)
                views.setContentDescription(
                    R.id.widget_record,
                    context.getString(R.string.widget_open_recorder),
                )
                views.setOnClickPendingIntent(R.id.widget_record, open)
                return views
            }
            val chosen = RecorderSurfaceAvailability.supported(state.mode)
            val name = context.getString(chosen.title)
            views.setTextViewText(
                R.id.widget_title,
                if (height < MODE_HEIGHT) name else context.getString(R.string.app_name),
            )
            views.setImageViewResource(R.id.widget_record, CapIcons.Play)
            views.setContentDescription(
                R.id.widget_record,
                context.getString(R.string.widget_start_mode, name),
            )
            for (mode in RecorderLaunchMode.entries) {
                val id =
                    when (mode) {
                        RecorderLaunchMode.INSTANT -> R.id.widget_mode_instant
                        RecorderLaunchMode.STUDIO -> R.id.widget_mode_studio
                        RecorderLaunchMode.SCREENSHOT -> R.id.widget_mode_screenshot
                    }
                val enabled = RecorderSurfaceAvailability.available(mode)
                views.setViewVisibility(id, if (enabled) View.VISIBLE else View.GONE)
                if (!enabled) continue
                views.setInt(
                    id,
                    "setBackgroundResource",
                    if (chosen == mode) R.drawable.widget_mode_selected else R.drawable.widget_mode,
                )
                views.setContentDescription(
                    id,
                    context.getString(
                        if (chosen == mode) R.string.widget_chosen_mode
                        else R.string.widget_select_mode,
                        context.getString(mode.title),
                    ),
                )
                views.setOnClickPendingIntent(id, chooseIntent(context, mode))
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
            views.setViewVisibility(
                R.id.widget_screenshot,
                if (screenshots) View.VISIBLE else View.GONE,
            )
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
