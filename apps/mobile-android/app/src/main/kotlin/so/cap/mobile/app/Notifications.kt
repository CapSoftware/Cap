package so.cap.mobile.app

import android.Manifest
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.graphics.drawable.Icon
import android.os.Build
import androidx.core.net.toUri
import kotlin.time.Duration.Companion.minutes
import so.cap.kit.CapId
import so.cap.mobile.MainActivity
import so.cap.mobile.R
import so.cap.mobile.services.ScreenRecordingService
import so.cap.mobile.services.StudioRecordingService
import so.cap.mobile.services.UploadActions

fun preparingTag(capId: String) = "preparing-$capId"

class Notifications(private val context: Context) {
    private val manager = context.getSystemService(NotificationManager::class.java)

    init {
        manager.createNotificationChannel(
            NotificationChannel(
                UPLOADS,
                context.getString(R.string.notification_channel_uploads),
                NotificationManager.IMPORTANCE_LOW,
            )
        )
        manager.createNotificationChannel(
            NotificationChannel(
                RECORDING,
                context.getString(R.string.notification_channel_recording),
                NotificationManager.IMPORTANCE_LOW,
            )
        )
        manager.createNotificationChannel(
            NotificationChannel(
                TRANSCRIPTION,
                context.getString(R.string.notification_channel_transcription),
                NotificationManager.IMPORTANCE_LOW,
            )
        )
        manager.createNotificationChannel(
            NotificationChannel(
                EXPORTS,
                context.getString(R.string.notification_channel_exports),
                NotificationManager.IMPORTANCE_LOW,
            )
        )
    }

    fun transcribing(percent: Int?, timeLeft: String?, cancel: PendingIntent): Notification =
        builder(TRANSCRIPTION, context.getString(R.string.captions_notification_title), null)
            .setSmallIcon(R.drawable.ic_closed_caption)
            .setContentText(timeLeft)
            .setOngoing(true)
            .setProgress(100, percent ?: 0, percent == null)
            .addAction(
                Notification.Action.Builder(
                        null as Icon?,
                        context.getString(R.string.captions_cancel),
                        cancel,
                    )
                    .build()
            )
            .build()

    fun exporting(percent: Int, timeLeft: String, cancel: PendingIntent): Notification =
        builder(EXPORTS, context.getString(R.string.export_notification_title), null)
            .setSmallIcon(R.drawable.ic_notification)
            .setContentText(timeLeft)
            .setOngoing(true)
            .setProgress(100, percent, percent == 0)
            .addAction(
                Notification.Action.Builder(
                        null as Icon?,
                        context.getString(R.string.export_cancel_confirm),
                        cancel,
                    )
                    .build()
            )
            .also {
                if (
                    Build.VERSION.SDK_INT >= Build.VERSION_CODES.BAKLAVA &&
                        Build.VERSION.SDK_INT_FULL >= Build.VERSION_CODES_FULL.BAKLAVA_1
                ) {
                    it.setRequestPromotedOngoing(true).setShortCriticalText("$percent%")
                }
            }
            .build()

    fun exported(title: String): Notification =
        builder(EXPORTS, context.getString(R.string.export_notification_done), null)
            .setSmallIcon(R.drawable.ic_check_circle)
            .setContentText(title)
            .setAutoCancel(true)
            .build()

    fun exportFailed(message: String): Notification =
        builder(EXPORTS, context.getString(R.string.export_stopped), null)
            .setSmallIcon(R.drawable.ic_error)
            .setContentText(message)
            .setStyle(Notification.BigTextStyle().bigText(message))
            .setAutoCancel(true)
            .build()

    fun recording(
        startedAtMillis: Long,
        withCamera: Boolean,
        stopping: Boolean,
        studio: Boolean = false,
        paused: Boolean = false,
    ): Notification =
        builder(
                RECORDING,
                RecordingCopy.title(withCamera, stopping),
                link = null,
            )
            .setContentIntent(
                PendingIntent.getActivity(
                    context,
                    0,
                    Intent().setClassName(context, MainActivity.STOP_SCREEN_RECORDING),
                    PendingIntent.FLAG_IMMUTABLE,
                )
            )
            .setSmallIcon(R.drawable.ic_notification)
            .setContentText(RecordingCopy.detail(stopping, studio, paused))
            .setOngoing(true)
            .setGroup(RECORDING)
            .setShowWhen(!paused)
            .setWhen(startedAtMillis)
            .setUsesChronometer(!paused)
            .also {
                if (!stopping) {
                    it.addAction(
                        Notification.Action.Builder(
                                Icon.createWithResource(
                                    context,
                                    if (paused) R.drawable.ic_play_arrow else R.drawable.ic_pause,
                                ),
                                if (paused) "Resume" else "Pause",
                                if (studio)
                                    StudioRecordingService.togglePauseFromNotification(context)
                                else ScreenRecordingService.togglePauseFromNotification(context),
                            )
                            .build()
                    )
                    it.addAction(
                        Notification.Action.Builder(
                                Icon.createWithResource(
                                    context,
                                    R.drawable.ic_radio_button_checked,
                                ),
                                "Stop",
                                if (studio) StudioRecordingService.stopFromNotification(context)
                                else ScreenRecordingService.stopFromNotification(context),
                            )
                            .build()
                    )
                }
                if (
                    Build.VERSION.SDK_INT >= Build.VERSION_CODES.BAKLAVA &&
                        Build.VERSION.SDK_INT_FULL >= Build.VERSION_CODES_FULL.BAKLAVA_1
                ) {
                    it.setRequestPromotedOngoing(true)
                }
            }
            .build()

    fun recordingCountdown(recordingAtMillis: Long): Notification =
        builder(RECORDING, context.getString(R.string.screen_recording_countdown), null)
            .setSmallIcon(R.drawable.ic_schedule)
            .setContentText(context.getString(R.string.screen_recording_countdown_detail))
            .setOngoing(true)
            .setGroup(RECORDING)
            .setShowWhen(true)
            .setWhen(recordingAtMillis)
            .setUsesChronometer(true)
            .setChronometerCountDown(true)
            .build()

    fun recordingSaved(capId: String?, text: String): Notification =
        builder(
                RECORDING,
                context.getString(R.string.screen_recording_saved),
                capId?.let(CapId::parse)?.let(::capLink),
            )
            .setSmallIcon(R.drawable.ic_check_circle)
            .setContentText(text)
            .setStyle(Notification.BigTextStyle().bigText(text))
            .setAutoCancel(true)
            .build()

    fun studioSaved(
        detail: String = context.getString(R.string.studio_recording_saved_detail)
    ): Notification =
        builder(RECORDING, context.getString(R.string.studio_recording_saved), null)
            .setContentIntent(
                PendingIntent.getActivity(
                    context,
                    0,
                    context.packageManager.getLaunchIntentForPackage(context.packageName),
                    PendingIntent.FLAG_IMMUTABLE,
                )
            )
            .setSmallIcon(R.drawable.ic_check_circle)
            .setContentText(detail)
            .setAutoCancel(true)
            .build()

    fun screenshotCountdown(captureAtMillis: Long): Notification =
        builder(RECORDING, context.getString(R.string.screenshot_counting), null)
            .setSmallIcon(R.drawable.ic_timer)
            .setContentText(context.getString(R.string.screenshot_counting_detail))
            .setOngoing(true)
            .setShowWhen(true)
            .setWhen(captureAtMillis)
            .setUsesChronometer(true)
            .setChronometerCountDown(true)
            .build()

    fun screenshotReady(id: String): Notification =
        builder(RECORDING, context.getString(R.string.screenshot_ready), null)
            .setGroup(RECORDING)
            .setSmallIcon(R.drawable.ic_check_circle)
            .setContentText(context.getString(R.string.screenshot_ready_detail))
            .setContentIntent(
                PendingIntent.getActivity(
                    context,
                    0,
                    Intent(context, MainActivity::class.java)
                        .setAction(MainActivity.OPEN_SCREENSHOT)
                        .putExtra(MainActivity.OPEN_SCREENSHOT, id),
                    PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
                )
            )
            .setAutoCancel(true)
            .build()

    fun recordingFailed(message: String): Notification =
        builder(RECORDING, message, null)
            .setSmallIcon(R.drawable.ic_error)
            .setAutoCancel(true)
            .build()

    fun upload(title: String, kind: LiveKind, state: LiveState, stale: Boolean): Notification {
        return uploadBuilder(title, kind, state, stale).build()
    }

    internal fun temporaryPreparation(title: String, kind: LiveKind): Notification =
        uploadBuilder(title, kind, LiveState(LivePhase.Preparing), stale = false)
            .setTimeoutAfter(PREPARATION_TIMEOUT.inWholeMilliseconds)
            .build()

    private fun uploadBuilder(
        title: String,
        kind: LiveKind,
        state: LiveState,
        stale: Boolean,
    ): Notification.Builder {
        val name = title.ifEmpty { "Cap" }
        val builder =
            builder(
                    UPLOADS,
                    LiveCopy.headline(name, state),
                    state.capId?.let(CapId::parse)?.let(::capLink),
                )
                .setSmallIcon(R.drawable.ic_upload_file)
                .setContentText(LiveCopy.body(name, kind, state, stale))
        val determinate = state.phase == LivePhase.Uploading || state.phase == LivePhase.Importing
        if (state.isActive) {
            val capId = state.capId
            if (capId != null && state.shareUrl != null) {
                builder.addAction(
                    Notification.Action.Builder(
                            null,
                            context.getString(R.string.cap_action_share),
                            UploadActions.share(context, capId, state.shareUrl),
                        )
                        .build()
                )
            }
            if (capId != null && kind != LiveKind.Loom) {
                builder.addAction(
                    Notification.Action.Builder(
                            null,
                            context.getString(R.string.action_cancel_upload),
                            UploadActions.cancelUpload(context, capId),
                        )
                        .build()
                )
            }
        }
        when (state.phase) {
            LivePhase.Preparing,
            LivePhase.Finishing,
            LivePhase.Uploading,
            LivePhase.Importing ->
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.BAKLAVA) {
                    builder
                        .setOngoing(true)
                        .setStyle(
                            Notification.ProgressStyle()
                                .setProgressIndeterminate(!determinate)
                                .setProgress(state.percent)
                        )
                    if (Build.VERSION.SDK_INT_FULL >= Build.VERSION_CODES_FULL.BAKLAVA_1) {
                        builder.setRequestPromotedOngoing(true)
                    }
                    if (determinate) builder.setShortCriticalText("${state.percent}%")
                } else {
                    builder.setOngoing(true).setProgress(100, state.percent, !determinate)
                }
            LivePhase.Done ->
                builder.setAutoCancel(true).setTimeoutAfter(15.minutes.inWholeMilliseconds)
            LivePhase.Failed ->
                builder.setAutoCancel(true).setTimeoutAfter(60.minutes.inWholeMilliseconds)
        }
        return builder
    }

    internal fun isPosted(tag: String): Boolean =
        manager.activeNotifications.any { it.id == ID && it.tag == tag }

    fun post(tag: String, notification: Notification) {
        if (canPost) manager.notify(tag, ID, notification)
    }

    fun post(id: Int, notification: Notification) {
        if (canPost) manager.notify(id, notification)
    }

    fun cancel(tag: String) = manager.cancel(tag, ID)

    private val canPost: Boolean
        get() =
            Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU ||
                context.checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) ==
                    PackageManager.PERMISSION_GRANTED

    private fun builder(channel: String, title: String, link: String?): Notification.Builder =
        Notification.Builder(context, channel)
            .setContentTitle(title)
            .setOnlyAlertOnce(true)
            .setContentIntent(
                if (link != null) {
                    open(link)
                } else {
                    context.packageManager.getLaunchIntentForPackage(context.packageName)?.let {
                        PendingIntent.getActivity(context, 0, it, PendingIntent.FLAG_IMMUTABLE)
                    }
                }
            )

    private fun open(link: String): PendingIntent =
        PendingIntent.getActivity(
            context,
            0,
            Intent(Intent.ACTION_VIEW, link.toUri(), context, MainActivity::class.java),
            PendingIntent.FLAG_IMMUTABLE,
        )

    private companion object {
        const val UPLOADS = "uploads"
        const val RECORDING = "recording"
        const val TRANSCRIPTION = "transcription"
        const val EXPORTS = "exports"
        const val ID = 1
    }
}
