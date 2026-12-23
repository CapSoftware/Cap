package so.cap.mobile.services

import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.os.Build
import android.os.SystemClock
import android.text.format.DateUtils
import android.view.View
import android.widget.RemoteViews
import androidx.core.net.toUri
import so.cap.kit.CapFormat
import so.cap.kit.CapId
import so.cap.kit.DeepLink
import so.cap.kit.RecorderLaunchMode
import so.cap.kit.SafeUrl
import so.cap.mobile.MainActivity
import so.cap.mobile.R
import so.cap.mobile.app.LatestCap
import so.cap.mobile.app.capLink
import so.cap.mobile.features.record.RecorderSurfaceState
import so.cap.mobile.features.record.RecorderSurfaceStatus

internal class RecorderWidget(
    private val context: Context,
    private val state: RecorderSurfaceState,
    private val caps: List<LatestCap>,
    private val signedIn: Boolean,
) {
    private val idle = state.status == RecorderSurfaceStatus.Idle
    private val chosen = RecorderSurfaceAvailability.supported(state.mode)

    fun views(shape: WidgetShape): RemoteViews =
        when (shape.layout) {
            WidgetLayout.Button -> button()
            WidgetLayout.Column -> layout(R.layout.widget_column).also { recorder(it, shape) }
            WidgetLayout.Row -> layout(R.layout.widget_row).also { recorder(it, shape) }
            WidgetLayout.Recents ->
                layout(R.layout.widget_list).also {
                    recorder(it, shape)
                    recents(it, shape.caps)
                }
        }

    private fun button(): RemoteViews {
        if (idle) {
            return layout(R.layout.widget_button).apply {
                setTextViewText(R.id.widget_button_label, context.getString(chosen.title))
                setContentDescription(android.R.id.background, startDescription(chosen))
                setOnClickPendingIntent(android.R.id.background, startIntent(chosen))
            }
        }
        val stop = stopFromSurface(context, state.mode)
        return layout(R.layout.widget_button_live).apply {
            clock(this)
            setContentDescription(
                android.R.id.background,
                context.getString(
                    when {
                        stop == null -> R.string.widget_recording
                        state.status == RecorderSurfaceStatus.Starting -> R.string.action_cancel
                        else -> R.string.widget_stop_recording
                    }
                ),
            )
            setOnClickPendingIntent(android.R.id.background, stop ?: openRecorder())
        }
    }

    private fun recorder(views: RemoteViews, shape: WidgetShape) {
        views.setViewVisibility(R.id.widget_starts, if (idle) View.VISIBLE else View.GONE)
        views.setViewVisibility(R.id.widget_progress, if (idle) View.GONE else View.VISIBLE)
        if (idle) starts(views, shape) else live(views)
    }

    private fun starts(views: RemoteViews, shape: WidgetShape) {
        val offered = offered(shape.starts)
        for (mode in RecorderLaunchMode.entries) {
            val ids = StartIds.of(mode)
            views.setViewVisibility(ids.start, if (mode in offered) View.VISIBLE else View.GONE)
            if (mode !in offered) continue
            val filled = mode == chosen
            views.setInt(
                ids.start,
                "setBackgroundResource",
                if (filled) R.drawable.widget_filled else R.drawable.widget_quiet,
            )
            views.textColor(
                ids.label,
                if (filled) R.color.widget_on_primary else R.color.widget_text,
            )
            views.textColor(
                ids.detail,
                if (filled) R.color.widget_on_primary_secondary else R.color.widget_text_secondary,
            )
            views.setViewVisibility(ids.detail, if (shape.details) View.VISIBLE else View.GONE)
            views.setContentDescription(ids.start, startDescription(mode))
            views.setOnClickPendingIntent(ids.start, startIntent(mode))
        }
    }

    private fun offered(count: Int): List<RecorderLaunchMode> {
        val available = RecorderSurfaceAvailability.modes()
        if (available.size <= count) return available
        val beside = available.last { it != chosen }
        return available.filter { it == chosen || it == beside }
    }

    private fun live(views: RemoteViews) {
        val starting = state.status == RecorderSurfaceStatus.Starting
        val paused = state.status == RecorderSurfaceStatus.Paused
        clock(views)
        views.setTextViewText(
            R.id.widget_state,
            context.getString(
                when {
                    starting -> R.string.widget_starting
                    paused -> R.string.widget_paused
                    else -> R.string.widget_recording
                }
            ),
        )
        val stop = stopFromSurface(context, state.mode)
        val pause = if (starting) null else pauseFromSurface(context, state.mode)
        views.setViewVisibility(R.id.widget_stop, if (stop == null) View.GONE else View.VISIBLE)
        views.setViewVisibility(R.id.widget_pause, if (pause == null) View.GONE else View.VISIBLE)
        views.setTextViewText(
            R.id.widget_stop,
            context.getString(if (starting) R.string.action_cancel else R.string.notice_stop),
        )
        views.setTextViewText(
            R.id.widget_pause,
            context.getString(if (paused) R.string.notice_resume else R.string.notice_pause),
        )
        if (stop != null) views.setOnClickPendingIntent(R.id.widget_stop, stop)
        if (pause != null) views.setOnClickPendingIntent(R.id.widget_pause, pause)
        views.setOnClickPendingIntent(R.id.widget_progress, openRecorder())
    }

    private fun clock(views: RemoteViews) {
        val elapsed = state.elapsedMillis(System.currentTimeMillis())
        val running = state.status == RecorderSurfaceStatus.Live
        val still = state.status == RecorderSurfaceStatus.Paused
        views.setViewVisibility(R.id.widget_chronometer, if (running) View.VISIBLE else View.GONE)
        views.setViewVisibility(R.id.widget_clock, if (still) View.VISIBLE else View.GONE)
        views.setChronometer(
            R.id.widget_chronometer,
            SystemClock.elapsedRealtime() - elapsed,
            null,
            running,
        )
        views.setTextViewText(R.id.widget_clock, DateUtils.formatElapsedTime(elapsed / 1000))
    }

    private fun recents(views: RemoteViews, count: Int) {
        views.removeAllViews(R.id.widget_caps)
        val empty = caps.isEmpty()
        views.setViewVisibility(R.id.widget_caps, if (empty) View.GONE else View.VISIBLE)
        views.setViewVisibility(R.id.widget_no_caps, if (empty) View.VISIBLE else View.GONE)
        if (empty) {
            views.setTextViewText(
                R.id.widget_no_caps,
                context.getString(
                    if (signedIn) R.string.widget_no_caps else R.string.widget_signed_out
                ),
            )
            views.setOnClickPendingIntent(R.id.widget_no_caps, openCap())
            return
        }
        for (latest in caps.take(count)) row(latest)?.let { views.addView(R.id.widget_caps, it) }
    }

    private fun row(latest: LatestCap): RemoteViews? {
        val cap = latest.cap
        val id = CapId.parse(cap.id) ?: return null
        val row = layout(R.layout.widget_cap)
        if (latest.picture != null) row.setImageViewBitmap(R.id.widget_cap_picture, latest.picture)
        row.setTextViewText(R.id.widget_cap_title, cap.title)
        row.setTextViewText(R.id.widget_cap_meta, meta(latest))
        row.setOnClickPendingIntent(
            R.id.widget_cap,
            activity(
                Intent(Intent.ACTION_VIEW, capLink(id).toUri(), context, MainActivity::class.java)
            ),
        )
        val link = SafeUrl.web(cap.shareUrl)
        row.setViewVisibility(R.id.widget_cap_copy, if (link == null) View.GONE else View.VISIBLE)
        if (link != null) {
            row.setContentDescription(
                R.id.widget_cap_copy,
                context.getString(R.string.widget_copy_link, cap.title),
            )
            row.setOnClickPendingIntent(
                R.id.widget_cap_copy,
                UploadActions.copyLink(context, cap.id, cap.title, link, kind = null),
            )
        }
        return row
    }

    private fun meta(latest: LatestCap): String {
        val day =
            DateUtils.formatDateTime(
                context,
                latest.cap.createdAt.toEpochMilli(),
                DateUtils.FORMAT_SHOW_DATE or DateUtils.FORMAT_ABBREV_MONTH,
            )
        val length = CapFormat.duration(latest.cap.durationSeconds) ?: return day
        return context.getString(R.string.widget_meta, length, day)
    }

    private fun startDescription(mode: RecorderLaunchMode): String =
        if (mode == RecorderLaunchMode.SCREENSHOT) {
            context.getString(R.string.widget_take_screenshot)
        } else {
            context.getString(R.string.widget_start_mode, context.getString(mode.title))
        }

    private fun startIntent(mode: RecorderLaunchMode): PendingIntent =
        activity(
            Intent(
                    Intent.ACTION_VIEW,
                    DeepLink.recorderUrl(mode, true).toUri(),
                    context,
                    RecorderStartActivity::class.java,
                )
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TOP)
        )

    private fun openRecorder(): PendingIntent =
        activity(
            Intent(
                    Intent.ACTION_VIEW,
                    DeepLink.recorderUrl(null, false).toUri(),
                    context,
                    MainActivity::class.java,
                )
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TOP)
        )

    private fun openCap(): PendingIntent =
        activity(
            Intent(context, MainActivity::class.java)
                .setAction(Intent.ACTION_MAIN)
                .addCategory(Intent.CATEGORY_LAUNCHER)
        )

    private fun activity(intent: Intent): PendingIntent =
        PendingIntent.getActivity(
            context,
            0,
            intent,
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )

    private fun RemoteViews.textColor(view: Int, color: Int) {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            setColor(view, "setTextColor", color)
        } else {
            setTextColor(view, context.getColor(color))
        }
    }

    private fun layout(id: Int) = RemoteViews(context.packageName, id)

    private class StartIds(val start: Int, val label: Int, val detail: Int) {
        companion object {
            fun of(mode: RecorderLaunchMode) =
                when (mode) {
                    RecorderLaunchMode.INSTANT ->
                        StartIds(
                            R.id.widget_instant,
                            R.id.widget_instant_label,
                            R.id.widget_instant_detail,
                        )
                    RecorderLaunchMode.STUDIO ->
                        StartIds(
                            R.id.widget_studio,
                            R.id.widget_studio_label,
                            R.id.widget_studio_detail,
                        )
                    RecorderLaunchMode.SCREENSHOT ->
                        StartIds(
                            R.id.widget_screenshot,
                            R.id.widget_screenshot_label,
                            R.id.widget_screenshot_detail,
                        )
                }
        }
    }
}
