package so.cap.mobile.services.capture

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.graphics.Bitmap
import android.graphics.drawable.Icon
import androidx.core.graphics.scale
import java.io.File
import java.io.IOException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import so.cap.mobile.CapApplication
import so.cap.mobile.MainActivity
import so.cap.mobile.R
import so.cap.mobile.app.Notifications
import so.cap.mobile.app.ScreenshotProjects
import so.cap.mobile.services.ScreenshotService

/** What stands in for the card when Cap may not draw over other apps: the same, as a heads-up. */
class CaptureNotices(
    private val context: Context,
    private val notifications: Notifications,
    private val screenshots: ScreenshotProjects,
) {
    private val manager = context.getSystemService(NotificationManager::class.java)

    init {
        manager.createNotificationChannel(
            NotificationChannel(
                    CHANNEL,
                    context.getString(R.string.notification_channel_captures),
                    NotificationManager.IMPORTANCE_HIGH,
                )
                .apply { setSound(null, null) }
        )
    }

    /** Copies the picture to where other apps can read it, so call it off the main thread. */
    fun screenshot(id: String, picture: Bitmap) {
        val file =
            try {
                screenshots.source(id).copyTo(screenshots.export(id))
            } catch (_: IOException) {
                return notifications.post(SCREENSHOT, notifications.screenshotReady(id))
            }
        val small =
            (PICTURE_HEIGHT_PIXELS.toFloat() / picture.height).let {
                if (it < 1f) picture.scale((picture.width * it).toInt(), PICTURE_HEIGHT_PIXELS)
                else picture
            }
        val share =
            PendingIntent.getActivity(
                context,
                SCREENSHOT,
                PictureOutput.shareSheet(PictureOutput.uri(context, file)),
                PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
            )
        // Replacing the quiet one that is there would stay quiet.
        manager.cancel(SCREENSHOT)
        notifications.post(
            SCREENSHOT,
            builder(R.drawable.ic_check_circle)
                .setContentTitle(context.getString(R.string.screenshot_ready))
                .setContentText(context.getString(R.string.screenshot_ready_detail))
                .setLargeIcon(small)
                .setStyle(
                    Notification.BigPictureStyle().bigPicture(small).bigLargeIcon(null as Icon?)
                )
                .setContentIntent(edit(id))
                .addAction(action(R.string.capture_card_share, share))
                .addAction(action(R.string.capture_card_copy, broadcast(COPY, id, file)))
                .addAction(action(R.string.capture_card_save, broadcast(SAVE, id, file)))
                .build(),
        )
    }

    internal fun said(text: Int) =
        notifications.post(
            SCREENSHOT,
            builder(R.drawable.ic_check_circle)
                .setContentTitle(context.getString(text))
                .setTimeoutAfter(SAID_MILLIS)
                .build(),
        )

    fun forget() = manager.cancel(SCREENSHOT)

    private fun builder(icon: Int) =
        Notification.Builder(context, CHANNEL)
            .setSmallIcon(icon)
            .setAutoCancel(true)
            .setOnlyAlertOnce(true)

    private fun action(label: Int, intent: PendingIntent) =
        Notification.Action.Builder(null as Icon?, context.getString(label), intent).build()

    private fun edit(id: String) =
        PendingIntent.getActivity(
            context,
            0,
            Intent(context, MainActivity::class.java)
                .setAction(MainActivity.OPEN_SCREENSHOT)
                .putExtra(MainActivity.OPEN_SCREENSHOT, id),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )

    private fun broadcast(action: String, id: String, file: File) =
        PendingIntent.getBroadcast(
            context,
            SCREENSHOT,
            Intent(context, CaptureNoticeReceiver::class.java)
                .setAction(action)
                .putExtra(ID, id)
                .putExtra(FILE, file.path),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )

    internal companion object {
        const val SCREENSHOT = 8
        const val COPY = "so.cap.mobile.capture.copy"
        const val SAVE = "so.cap.mobile.capture.save"
        const val ID = "id"
        const val FILE = "file"
        private const val CHANNEL = "captures"
        private const val PICTURE_HEIGHT_PIXELS = 720
        private const val SAID_MILLIS = 4_000L
    }
}

class CaptureNoticeReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        val id = intent.getStringExtra(CaptureNotices.ID) ?: return
        val file = File(intent.getStringExtra(CaptureNotices.FILE) ?: return)
        val notices = (context.applicationContext as CapApplication).services.captureNotices
        ScreenshotService.opened(id)
        if (intent.action == CaptureNotices.COPY) {
            PictureOutput.copy(context, PictureOutput.uri(context, file))
            return notices.said(R.string.screenshot_copied)
        }
        val pending = goAsync()
        CoroutineScope(Dispatchers.IO).launch {
            try {
                val saved = PictureOutput.save(context, file)
                notices.said(
                    if (saved) R.string.capture_card_saved_place
                    else R.string.capture_card_not_saved_place
                )
            } finally {
                pending.finish()
            }
        }
    }
}
