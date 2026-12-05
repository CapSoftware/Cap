package so.cap.mobile.services

import android.Manifest
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.pm.PackageManager
import android.os.Build
import kotlin.math.roundToInt
import so.cap.kit.PendingUpload
import so.cap.mobile.R

class UploadNotifications(private val context: Context) {
    private val manager = context.getSystemService(NotificationManager::class.java)

    init {
        manager.createNotificationChannel(
            NotificationChannel(
                CHANNEL,
                context.getString(R.string.notification_channel_uploads),
                NotificationManager.IMPORTANCE_LOW,
            )
        )
    }

    fun uploading(record: PendingUpload, fraction: Double): Notification {
        val percent = (fraction * 100).roundToInt()
        return builder("$percent%")
            .setContentText(uploadNotificationCopy(record.title, record.linkCopied))
            .setProgress(100, percent, false)
            .setOngoing(true)
            .addAction(
                Notification.Action.Builder(
                        null,
                        context.getString(R.string.cap_action_share),
                        UploadActions.share(context, record.capId, record.shareUrl),
                    )
                    .build()
            )
            .addAction(
                Notification.Action.Builder(
                        null,
                        context.getString(R.string.action_cancel_upload),
                        UploadActions.cancelUpload(context, record.capId),
                    )
                    .build()
            )
            .build()
    }

    fun finishing(title: String): Notification =
        builder(title)
            .setContentText(context.getString(R.string.notification_finishing))
            .setProgress(100, 100, false)
            .setOngoing(true)
            .build()

    fun uploaded(capId: String, title: String) =
        post(
            capId,
            builder(title)
                .setContentText(context.getString(R.string.notification_ready))
                .setAutoCancel(true)
                .build(),
        )

    fun uploadFailed(capId: String, title: String, message: String?) =
        post(
            capId,
            builder(title)
                .setContentText(message ?: context.getString(R.string.upload_failed))
                .setAutoCancel(true)
                .build(),
        )

    fun importing(capId: String, fraction: Double?) =
        post(
            capId,
            builder(context.getString(R.string.notification_loom_title))
                .setContentText(
                    if (fraction == null) {
                        context.getString(R.string.notification_loom_importing)
                    } else {
                        context.getString(
                            R.string.notification_loom_importing_percent,
                            (fraction * 100).roundToInt(),
                        )
                    }
                )
                .setProgress(100, ((fraction ?: 0.0) * 100).roundToInt(), fraction == null)
                .setOngoing(true)
                .build(),
        )

    fun imported(capId: String) =
        post(
            capId,
            builder(context.getString(R.string.notification_loom_title))
                .setContentText(context.getString(R.string.notification_ready))
                .setAutoCancel(true)
                .build(),
        )

    fun importFailed(capId: String) =
        post(
            capId,
            builder(context.getString(R.string.notification_loom_title))
                .setContentText(context.getString(R.string.notification_loom_failed))
                .setAutoCancel(true)
                .build(),
        )

    private fun builder(title: String): Notification.Builder =
        Notification.Builder(context, CHANNEL)
            .setSmallIcon(R.drawable.ic_upload_file)
            .setContentTitle(title)
            .setOnlyAlertOnce(true)
            .setContentIntent(
                context.packageManager.getLaunchIntentForPackage(context.packageName)?.let {
                    PendingIntent.getActivity(context, 0, it, PendingIntent.FLAG_IMMUTABLE)
                }
            )

    fun cancel(capId: String) = manager.cancel(capId, ID)

    private fun post(capId: String, notification: Notification) {
        if (
            Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU &&
                context.checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) !=
                    PackageManager.PERMISSION_GRANTED
        ) {
            return
        }
        manager.notify(capId, ID, notification)
    }

    private companion object {
        const val CHANNEL = "uploads"
        const val ID = 1
    }
}

fun uploadNotificationCopy(title: String, linkCopied: Boolean): String =
    if (linkCopied) "Uploading $title. The link is already copied." else "Uploading $title."
