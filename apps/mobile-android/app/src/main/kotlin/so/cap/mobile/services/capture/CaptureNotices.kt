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
import so.cap.kit.PngReader
import so.cap.mobile.CapApplication
import so.cap.mobile.MainActivity
import so.cap.mobile.R
import so.cap.mobile.app.Notifications
import so.cap.mobile.app.ScreenshotProjects
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.features.screenshot.copyImage
import so.cap.mobile.features.screenshot.saveImage
import so.cap.mobile.features.screenshot.shareSheet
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

    suspend fun picture(jobId: String): Bitmap? = notifications.art.latest(jobId)

    /** A whole page, shown by its beginning. Call it off the main thread. */
    fun page(id: String) {
        val beginning =
            try {
                PngReader.open(screenshots.source(id).inputStream())?.use {
                    val rows = minOf(it.width, it.height)
                    val pixels = IntArray(it.width * rows)
                    it.read(pixels, rows)
                    Bitmap.createBitmap(pixels, it.width, rows, Bitmap.Config.ARGB_8888)
                }
            } catch (_: IOException) {
                null
            } ?: return notifications.post(SCREENSHOT, notifications.screenshotReady(id))
        screenshot(id, beginning)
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
        val share = activity(SCREENSHOT, shareSheet(context, file))
        // Replacing the quiet one that is there would stay quiet.
        manager.cancel(SCREENSHOT)
        notifications.post(
            SCREENSHOT,
            builder(CapIcons.CheckCircle)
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

    /**
     * The card for a recording as a heads-up. It goes by itself like the card does, because the
     * recording has a lasting notification of its own.
     */
    fun recording(picture: Bitmap?, length: String, status: String, open: Intent, share: Intent?) {
        val builder =
            builder(CapIcons.CheckCircle)
                .setContentTitle(context.getString(R.string.screen_recording_saved))
                .setContentText("$length  $status")
                .setLargeIcon(picture)
                .setTimeoutAfter(RECORDING_MILLIS)
                .setContentIntent(activity(OPEN_REQUEST, open))
                .addAction(action(R.string.capture_card_open, activity(OPEN_REQUEST, open)))
        share?.let {
            builder.addAction(action(R.string.capture_card_share, activity(SHARE_REQUEST, it)))
        }
        if (share == null) return notifications.post(RECORDING, builder.build())
        // Android drops updates while the upload is posting its own, but not something new.
        manager.cancel(RECORDING)
        notifications.post(RECORDING_LINK, builder.build())
    }

    fun showsRecording(): Boolean = manager.activeNotifications.any { it.id == RECORDING }

    private fun activity(request: Int, intent: Intent) =
        PendingIntent.getActivity(
            context,
            request,
            intent,
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )

    /**
     * While a whole page is being captured. If the control on the screen isn't [seen], this has to
     * be noticed, because it is the only way to finish.
     */
    fun scrolling(seen: Boolean): Notification =
        (if (seen) quiet() else builder(CapIcons.LongScreenshot).setOnlyAlertOnce(false))
            .setContentTitle(context.getString(R.string.long_screenshot_scroll))
            .setContentText(context.getString(R.string.long_screenshot_done_here))
            .setGroup(Notifications.LIVE)
            .setOngoing(true)
            .setAutoCancel(false)
            .addAction(
                action(R.string.long_screenshot_done, service(ScreenshotService.ACTION_DONE))
            )
            .addAction(
                action(
                    R.string.long_screenshot_cancel_short,
                    service(ScreenshotService.ACTION_CANCEL),
                )
            )
            .build()

    fun joining(): Notification =
        quiet()
            .setContentTitle(context.getString(R.string.long_screenshot_joining))
            .setProgress(0, 0, true)
            .setGroup(Notifications.LIVE)
            .setOngoing(true)
            .build()

    private fun quiet() =
        Notification.Builder(context, Notifications.RECORDING).setSmallIcon(CapIcons.LongScreenshot)

    private fun service(action: String) =
        PendingIntent.getService(
            context,
            0,
            Intent(context, ScreenshotService::class.java).setAction(action),
            PendingIntent.FLAG_IMMUTABLE,
        )

    internal fun said(text: Int) =
        notifications.post(
            SCREENSHOT,
            builder(CapIcons.CheckCircle)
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
        const val RECORDING = 9
        const val RECORDING_LINK = 11
        const val COPY = "so.cap.mobile.capture.copy"
        const val SAVE = "so.cap.mobile.capture.save"
        const val ID = "id"
        const val FILE = "file"
        private const val CHANNEL = "captures"
        private const val PICTURE_HEIGHT_PIXELS = 720
        private const val SAID_MILLIS = 4_000L
        const val RECORDING_MILLIS = 8_000L
        private const val OPEN_REQUEST = 9
        private const val SHARE_REQUEST = 10
    }
}

class CaptureNoticeReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        val id = intent.getStringExtra(CaptureNotices.ID) ?: return
        val file = File(intent.getStringExtra(CaptureNotices.FILE) ?: return)
        val notices = (context.applicationContext as CapApplication).services.captureNotices
        ScreenshotService.opened(id)
        if (intent.action == CaptureNotices.COPY) {
            copyImage(context, file)
            return notices.said(R.string.screenshot_copied)
        }
        val pending = goAsync()
        CoroutineScope(Dispatchers.IO).launch {
            try {
                val saved = saveImage(context, file)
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
