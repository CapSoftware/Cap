package so.cap.mobile.services

import android.app.Activity
import android.app.Service
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.ServiceInfo
import android.content.res.Configuration
import android.graphics.Bitmap
import android.graphics.PixelFormat
import android.graphics.Rect
import android.hardware.display.DisplayManager
import android.hardware.display.VirtualDisplay
import android.media.Image
import android.media.ImageReader
import android.media.projection.MediaProjection
import android.media.projection.MediaProjectionManager
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.util.Size
import androidx.core.content.ContextCompat
import androidx.core.content.IntentCompat
import androidx.core.graphics.createBitmap
import java.io.File
import java.io.IOException
import java.util.UUID
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.MainScope
import kotlinx.coroutines.async
import kotlinx.coroutines.cancel
import kotlinx.coroutines.cancelAndJoin
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import so.cap.kit.ScreenInsets
import so.cap.kit.StatusBars
import so.cap.kit.StudioTrack
import so.cap.mobile.CapApplication
import so.cap.mobile.R
import so.cap.mobile.app.capOnScreen
import so.cap.mobile.features.screenshot.ScreenshotDoorActivity
import so.cap.mobile.services.capture.CapturedScreen
import so.cap.mobile.services.capture.LongScreenshot
import so.cap.mobile.services.capture.withoutBlackSides

sealed interface ScreenshotState {
    data object Idle : ScreenshotState

    data class Counting(val captureAt: Long) : ScreenshotState

    data object Capturing : ScreenshotState

    /** The person is scrolling through the page they want one tall screenshot of. */
    data object Scrolling : ScreenshotState

    data class Captured(val id: String) : ScreenshotState
}

class ScreenshotService : Service() {
    private val services
        get() = (application as CapApplication).services

    private val main = Handler(Looper.getMainLooper())
    private val scope = MainScope()
    private var consent: Intent? = null
    private var projection: MediaProjection? = null
    private var display: VirtualDisplay? = null
    private var reader: ImageReader? = null
    private var saving: Job? = null
    private var long: LongScreenshot? = null
    private var scrolledOn: Size? = null
    private var statusBar = AppStatusBar(0, false)

    private val projectionStopped =
        object : MediaProjection.Callback() {
            override fun onStop() {
                long?.end(mayOpen = false)
            }
        }

    /** Nobody is scrolling any more, and what is on the screen next is the lock screen. */
    private val screenOff =
        object : BroadcastReceiver() {
            override fun onReceive(context: Context, intent: Intent) {
                if (state.value is ScreenshotState.Counting) finish(failed = false)
                else long?.end(mayOpen = false)
            }
        }

    private val clearStatusBar = Runnable { clearStatusBar() }
    private val capture = Runnable { capture() }
    private val noFrame = Runnable { finish(failed = true) }

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        when (intent?.action) {
            ACTION_START -> start(intent)
            ACTION_DISCARD -> discard()
            ACTION_DONE -> long?.end(mayOpen = false)
            ACTION_CANCEL -> cancel()
        }
        return START_NOT_STICKY
    }

    override fun onConfigurationChanged(newConfig: Configuration) {
        super.onConfigurationChanged(newConfig)
        if (state.value is ScreenshotState.Counting) long?.refit()
        // The page is a different width now, so what there is of it is all there will be.
        if (state.value == ScreenshotState.Scrolling && screen().size != scrolledOn)
            long?.end(mayOpen = true, atLast = false)
    }

    override fun onDestroy() {
        long?.close()
        scope.cancel()
        super.onDestroy()
    }

    private fun start(intent: Intent) {
        if (consent != null) return
        val granted = IntentCompat.getParcelableExtra(intent, EXTRA_CONSENT, Intent::class.java)
        val delayMillis = intent.getIntExtra(EXTRA_DELAY, 0) * 1000L
        statusBar =
            AppStatusBar(
                intent.getIntExtra(EXTRA_STATUS_BAR, 0),
                intent.getBooleanExtra(EXTRA_STATUS_BAR_TURNED, false),
            )
        val captureAt = System.currentTimeMillis() + delayMillis
        val wholePage = intent.getBooleanExtra(EXTRA_WHOLE_PAGE, false)
        startForeground(
            NOTIFICATION_ID,
            services.notifications.screenshotCountdown(
                captureAt,
                services.captureNotices.cancel(),
                iconShows = true,
            ),
            ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PROJECTION,
        )
        consent = granted ?: return finish(failed = true)
        ContextCompat.registerReceiver(
            this,
            screenOff,
            IntentFilter(Intent.ACTION_SCREEN_OFF),
            ContextCompat.RECEIVER_NOT_EXPORTED,
        )
        state.value = ScreenshotState.Counting(captureAt)
        if (wholePage) scroll(project() ?: return finish(failed = true), captureAt)
        else main.postDelayed(clearStatusBar, delayMillis - STATUS_BAR_CLEARS_MILLIS)
    }

    private fun project(): MediaProjection? {
        val started =
            try {
                getSystemService(MediaProjectionManager::class.java)
                    .getMediaProjection(Activity.RESULT_OK, consent ?: return null)
            } catch (_: SecurityException) {
                null
            }
        started?.registerCallback(projectionStopped, main)
        projection = started
        return started
    }

    /**
     * Cap's own icons would be in the picture. Android keeps the notice for as long as the service
     * runs, so it stays without its icon.
     */
    private fun clearStatusBar() {
        val counting = state.value as? ScreenshotState.Counting ?: return
        services.notifications.cancel(READY_NOTIFICATION_ID)
        services.notifications.post(
            NOTIFICATION_ID,
            services.notifications.screenshotCountdown(
                counting.captureAt,
                services.captureNotices.cancel(),
                iconShows = false,
            ),
        )
        main.postDelayed(capture, STATUS_BAR_CLEARS_MILLIS)
    }

    private fun cancel() {
        if (state.value is ScreenshotState.Counting) finish(failed = false) else long?.cancel()
    }

    private fun scroll(started: MediaProjection, captureAt: Long) {
        long =
            LongScreenshot(
                    context = this,
                    projection = started,
                    folder = cacheDir,
                    statusBar = statusBar.height,
                    appearance = services.settings.appearance,
                    onStart = {
                        scrolledOn = screen().size
                        state.value = ScreenshotState.Scrolling
                        services.notifications.post(
                            NOTIFICATION_ID,
                            services.captureNotices.scrolling(seen = true),
                        )
                    },
                    onUnseen = {
                        services.notifications.post(
                            NOTIFICATION_ID,
                            services.captureNotices.scrolling(seen = false),
                        )
                    },
                    onEnd = ::scrolled,
                )
                .also { it.start(captureAt) }
    }

    private fun scrolled(end: LongScreenshot.End) {
        val failure =
            when (end) {
                is LongScreenshot.End.Page -> return keep(end)
                LongScreenshot.End.Cancelled -> null
                LongScreenshot.End.Failed -> R.string.long_screenshot_failed
                LongScreenshot.End.NoRoom -> R.string.long_screenshot_no_room
            }
        finish(failure)
    }

    private fun keep(end: LongScreenshot.End.Page) {
        state.value = ScreenshotState.Capturing
        services.notifications.post(NOTIFICATION_ID, services.captureNotices.joining())
        saving = scope.launch {
            val picture = File(cacheDir, "whole-page.png")
            val id =
                try {
                    withContext(Dispatchers.IO) {
                        end.page.use { page ->
                            picture.outputStream().use { page.spool.save(page.top, page.end, it) }
                            services.screenshotProjects
                                .create(page.width, page.rows) { out ->
                                    picture.inputStream().use { it.copyTo(out) }
                                }
                                .id
                        }
                    }
                } catch (_: IOException) {
                    return@launch finish(R.string.long_screenshot_no_room)
                } finally {
                    picture.delete()
                }
            state.value = ScreenshotState.Captured(id)
            if (capOnScreen() || end.mayOpen) {
                services.notifications.post(
                    READY_NOTIFICATION_ID,
                    services.notifications.screenshotReady(id),
                )
            } else {
                withContext(Dispatchers.IO) { services.captureNotices.page(id) }
            }
            if (end.mayOpen && !capOnScreen()) {
                startActivity(
                    ScreenshotDoorActivity.intent(this@ScreenshotService, id)
                        .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                )
            }
            release()
            stopForeground(STOP_FOREGROUND_REMOVE)
            stopSelf()
        }
    }

    private fun capture() {
        state.value = ScreenshotState.Capturing
        val screen = screen()
        val insets = ScreenInsetsProbe.measure(this, statusBar)
        val images =
            ImageReader.newInstance(
                screen.size.width,
                screen.size.height,
                PixelFormat.RGBA_8888,
                2,
            )
        reader = images
        // Android puts its own sign in the status bar for as long as the screen is shared.
        val started = project() ?: return finish(failed = true)
        images.setOnImageAvailableListener(
            { source ->
                val image = source.acquireLatestImage() ?: return@setOnImageAvailableListener
                source.setOnImageAvailableListener(null, null)
                main.removeCallbacks(noFrame)
                val bitmap = image.use(::bitmapOf)
                release()
                save(bitmap, screen.area, insets)
            },
            main,
        )
        display =
            try {
                started.createVirtualDisplay(
                    "Cap screenshot",
                    screen.size.width,
                    screen.size.height,
                    resources.configuration.densityDpi,
                    DisplayManager.VIRTUAL_DISPLAY_FLAG_AUTO_MIRROR,
                    images.surface,
                    null,
                    main,
                )
            } catch (_: SecurityException) {
                return finish(failed = true)
            }
        main.postDelayed(noFrame, FRAME_TIMEOUT_MILLIS)
    }

    private fun save(whole: Bitmap, area: Rect, measured: ScreenInsets?) {
        saving = scope.launch {
            val place = whole.withoutBlackSides(area)
            val bitmap =
                if (place.width() == whole.width) whole
                else Bitmap.createBitmap(whole, place.left, 0, place.width(), place.height())
            val insets = measured?.between(place.left, place.right)
            val id = async(Dispatchers.IO) { store(bitmap, insets) }
            val carded = services.captureCards.screenshot(bitmap, place, statusBar.height, id)
            val saved = id.await() ?: return@launch finish(failed = true)
            if (carded || capOnScreen()) {
                services.notifications.post(
                    READY_NOTIFICATION_ID,
                    services.notifications.screenshotReady(saved),
                )
            } else {
                withContext(Dispatchers.IO) { services.captureNotices.screenshot(saved, bitmap) }
            }
            state.value = ScreenshotState.Captured(saved)
            stopForeground(STOP_FOREGROUND_REMOVE)
            stopSelf()
        }
    }

    private fun store(bitmap: Bitmap, insets: ScreenInsets?): String? =
        try {
            val barColor =
                insets
                    ?.let { StatusBars.geometry(it, StudioTrack(bitmap.width, bitmap.height)) }
                    ?.let { ScreenInsetsProbe.barColor(bitmap, it.bar) }
            services.screenshotProjects
                .create(bitmap.width, bitmap.height, insets, barColor) {
                    bitmap.compress(Bitmap.CompressFormat.PNG, 100, it)
                }
                .id
        } catch (_: IOException) {
            null
        }

    private fun discard() {
        release()
        val pending = saving
        scope.launch {
            pending?.cancelAndJoin()
            state.value = ScreenshotState.Idle
            stopForeground(STOP_FOREGROUND_REMOVE)
            stopSelf()
        }
    }

    private fun screen(): CapturedScreen = CapturedScreen.of(this, statusBar.height)

    private fun release() {
        main.removeCallbacks(clearStatusBar)
        main.removeCallbacks(capture)
        main.removeCallbacks(noFrame)
        long?.close()
        long = null
        display?.release()
        display = null
        reader?.close()
        reader = null
        if (consent != null) unregisterReceiver(screenOff)
        consent = null
        projection?.let {
            it.unregisterCallback(projectionStopped)
            it.stop()
        }
        projection = null
    }

    private fun finish(failed: Boolean) = finish(if (failed) R.string.screenshot_failed else null)

    private fun finish(failure: Int?) {
        release()
        state.value = ScreenshotState.Idle
        if (failure != null) {
            services.notifications.post(
                READY_NOTIFICATION_ID,
                services.notifications.recordingFailed(getString(failure)),
            )
        }
        stopForeground(STOP_FOREGROUND_REMOVE)
        stopSelf()
    }

    companion object {
        private const val ACTION_START = "so.cap.mobile.screenshot.start"
        private const val ACTION_DISCARD = "so.cap.mobile.screenshot.discard"
        const val ACTION_DONE = "so.cap.mobile.screenshot.done"
        const val ACTION_CANCEL = "so.cap.mobile.screenshot.cancel"
        private const val EXTRA_WHOLE_PAGE = "whole-page"
        private const val EXTRA_CONSENT = "consent"
        private const val EXTRA_DELAY = "delay"
        private const val EXTRA_STATUS_BAR = "status-bar"
        private const val EXTRA_STATUS_BAR_TURNED = "status-bar-turned"
        private const val NOTIFICATION_ID = 7
        private const val READY_NOTIFICATION_ID = 8
        private const val STATUS_BAR_CLEARS_MILLIS = 1_000L
        private const val FRAME_TIMEOUT_MILLIS = 3_000L

        private val state = MutableStateFlow<ScreenshotState>(ScreenshotState.Idle)
        val current: StateFlow<ScreenshotState> = state.asStateFlow()

        fun start(
            context: Context,
            consent: Intent,
            delaySeconds: Int,
            statusBar: AppStatusBar,
            wholePage: Boolean = false,
        ) {
            context.startForegroundService(
                Intent(context, ScreenshotService::class.java)
                    .setAction(ACTION_START)
                    .putExtra(EXTRA_CONSENT, consent)
                    .putExtra(EXTRA_DELAY, delaySeconds)
                    .putExtra(EXTRA_STATUS_BAR, statusBar.height)
                    .putExtra(EXTRA_STATUS_BAR_TURNED, statusBar.turned)
                    .putExtra(EXTRA_WHOLE_PAGE, wholePage)
            )
        }

        suspend fun discard(context: Context) {
            if (state.value.isBusy()) {
                context.startService(
                    Intent(context, ScreenshotService::class.java).setAction(ACTION_DISCARD)
                )
                state.first { !it.isBusy() }
            }
            state.value = ScreenshotState.Idle
        }

        private fun ScreenshotState.isBusy(): Boolean =
            this is ScreenshotState.Counting ||
                this is ScreenshotState.Capturing ||
                this is ScreenshotState.Scrolling

        fun reopen(id: String) {
            if (isProjectId(id))
                state.compareAndSet(ScreenshotState.Idle, ScreenshotState.Captured(id))
        }

        // Any app can open Cap with an id of its choosing, and the id becomes a folder name.
        internal fun isProjectId(id: String): Boolean =
            try {
                UUID.fromString(id).toString() == id
            } catch (_: IllegalArgumentException) {
                false
            }

        fun opened(id: String) {
            state.compareAndSet(ScreenshotState.Captured(id), ScreenshotState.Idle)
        }

        internal fun bitmapOf(image: Image): Bitmap {
            val plane = image.planes[0]
            val padded = createBitmap(plane.rowStride / plane.pixelStride, image.height)
            padded.copyPixelsFromBuffer(plane.buffer)
            if (padded.width == image.width) return padded
            return Bitmap.createBitmap(padded, 0, 0, image.width, image.height).also {
                padded.recycle()
            }
        }
    }
}
