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
import so.cap.kit.DeepLink
import so.cap.mobile.MainActivity
import so.cap.mobile.R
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
    }

    fun recording(startedAtMillis: Long, withCamera: Boolean, stopping: Boolean): Notification =
        builder(
                RECORDING,
                RecordingCopy.title(withCamera, stopping),
                DeepLink.STOP_SCREEN_RECORDING_URL,
            )
            .setSmallIcon(R.drawable.ic_notification)
            .setContentText(RecordingCopy.detail(stopping))
            .setOngoing(true)
            .setShowWhen(true)
            .setWhen(startedAtMillis)
            .setUsesChronometer(true)
            .also {
                if (!stopping) {
                    it.addAction(
                        Notification.Action.Builder(
                                Icon.createWithResource(
                                    context,
                                    R.drawable.ic_radio_button_checked,
                                ),
                                "Stop",
                                open(DeepLink.STOP_SCREEN_RECORDING_URL),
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
        if (
            Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU &&
                context.checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) !=
                    PackageManager.PERMISSION_GRANTED
        ) {
            return
        }
        manager.notify(tag, ID, notification)
    }

    fun cancel(tag: String) = manager.cancel(tag, ID)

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
        const val ID = 1
    }
}
