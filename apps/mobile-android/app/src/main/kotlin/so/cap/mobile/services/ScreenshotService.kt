package so.cap.mobile.services

import android.app.Activity
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.graphics.Bitmap
import android.graphics.PixelFormat
import android.hardware.display.DisplayManager
import android.hardware.display.VirtualDisplay
import android.media.Image
import android.media.ImageReader
import android.media.projection.MediaProjection
import android.media.projection.MediaProjectionManager
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.view.Display
import android.view.Surface
import androidx.core.content.IntentCompat
import androidx.core.graphics.createBitmap
import java.io.IOException
import java.util.UUID
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.MainScope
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

sealed interface ScreenshotState {
    data object Idle : ScreenshotState

    data class Counting(val captureAt: Long) : ScreenshotState

    data object Capturing : ScreenshotState

    data class Captured(val id: String) : ScreenshotState
}

class ScreenshotService : Service() {
    private val services
        get() = (application as CapApplication).services

    private val main = Handler(Looper.getMainLooper())
    private val scope = MainScope()
    private var projection: MediaProjection? = null
    private var display: VirtualDisplay? = null
    private var reader: ImageReader? = null
    private var saving: Job? = null
    private var statusBar = AppStatusBar(0, false)

    private val projectionStopped =
        object : MediaProjection.Callback() {
            override fun onStop() {
                if (state.value is ScreenshotState.Counting) finish(failed = false)
            }
        }

    private val capture = Runnable { capture() }
    private val noFrame = Runnable { finish(failed = true) }

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        when (intent?.action) {
            ACTION_START -> start(intent)
            ACTION_DISCARD -> discard()
        }
        return START_NOT_STICKY
    }

    override fun onDestroy() {
        scope.cancel()
        super.onDestroy()
    }

    private fun start(intent: Intent) {
        if (projection != null) return
        val consent = IntentCompat.getParcelableExtra(intent, EXTRA_CONSENT, Intent::class.java)
        val delayMillis = intent.getIntExtra(EXTRA_DELAY, 0) * 1000L
        statusBar =
            AppStatusBar(
                intent.getIntExtra(EXTRA_STATUS_BAR, 0),
                intent.getBooleanExtra(EXTRA_STATUS_BAR_TURNED, false),
            )
        val captureAt = System.currentTimeMillis() + delayMillis
        startForeground(
            NOTIFICATION_ID,
            services.notifications.screenshotCountdown(captureAt),
            ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PROJECTION,
        )
        val started =
            consent?.let {
                getSystemService(MediaProjectionManager::class.java)
                    .getMediaProjection(Activity.RESULT_OK, it)
            } ?: return finish(failed = true)
        started.registerCallback(projectionStopped, main)
        projection = started
        state.value = ScreenshotState.Counting(captureAt)
        main.postDelayed(capture, delayMillis)
    }

    private fun capture() {
        val started = projection ?: return
        state.value = ScreenshotState.Capturing
        val (width, height) = screenSize()
        val insets = ScreenInsetsProbe.measure(this, statusBar)
        val images = ImageReader.newInstance(width, height, PixelFormat.RGBA_8888, 2)
        reader = images
        images.setOnImageAvailableListener(
            { source ->
                val image = source.acquireLatestImage() ?: return@setOnImageAvailableListener
                source.setOnImageAvailableListener(null, null)
                main.removeCallbacks(noFrame)
                val bitmap = image.use(::bitmapOf)
                release()
                save(bitmap, insets)
            },
            main,
        )
        display =
            try {
                started.createVirtualDisplay(
                    "Cap screenshot",
                    width,
                    height,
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

    private fun save(bitmap: Bitmap, insets: ScreenInsets?) {
        saving = scope.launch {
            val project =
                withContext(Dispatchers.IO) {
                    try {
                        val barColor =
                            insets
                                ?.let {
                                    StatusBars.geometry(
                                        it,
                                        StudioTrack(bitmap.width, bitmap.height),
                                    )
                                }
                                ?.let { ScreenInsetsProbe.barColor(bitmap, it.bar) }
                        services.screenshotProjects.create(
                            bitmap.width,
                            bitmap.height,
                            insets,
                            barColor,
                        ) {
                            bitmap.compress(Bitmap.CompressFormat.PNG, 100, it)
                        }
                    } catch (_: IOException) {
                        null
                    } finally {
                        bitmap.recycle()
                    }
                }
            if (project == null) return@launch finish(failed = true)
            services.notifications.post(
                READY_NOTIFICATION_ID,
                services.notifications.screenshotReady(project.id),
            )
            state.value = ScreenshotState.Captured(project.id)
            stopForeground(STOP_FOREGROUND_REMOVE)
            stopSelf()
        }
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

    private fun screenSize(): Pair<Int, Int> {
        val screen =
            getSystemService(DisplayManager::class.java).getDisplay(Display.DEFAULT_DISPLAY)
        val mode = screen.mode
        val turned =
            screen.rotation == Surface.ROTATION_90 || screen.rotation == Surface.ROTATION_270
        return if (turned) mode.physicalHeight to mode.physicalWidth
        else mode.physicalWidth to mode.physicalHeight
    }

    private fun release() {
        main.removeCallbacks(capture)
        main.removeCallbacks(noFrame)
        display?.release()
        display = null
        reader?.close()
        reader = null
        projection?.let {
            it.unregisterCallback(projectionStopped)
            it.stop()
        }
        projection = null
    }

    private fun finish(failed: Boolean) {
        release()
        state.value = ScreenshotState.Idle
        if (failed) {
            services.notifications.post(
                READY_NOTIFICATION_ID,
                services.notifications.recordingFailed(getString(R.string.screenshot_failed)),
            )
        }
        stopForeground(STOP_FOREGROUND_REMOVE)
        stopSelf()
    }

    companion object {
        private const val ACTION_START = "so.cap.mobile.screenshot.start"
        private const val ACTION_DISCARD = "so.cap.mobile.screenshot.discard"
        private const val EXTRA_CONSENT = "consent"
        private const val EXTRA_DELAY = "delay"
        private const val EXTRA_STATUS_BAR = "status-bar"
        private const val EXTRA_STATUS_BAR_TURNED = "status-bar-turned"
        private const val NOTIFICATION_ID = 7
        private const val READY_NOTIFICATION_ID = 8
        private const val FRAME_TIMEOUT_MILLIS = 3_000L

        private val state = MutableStateFlow<ScreenshotState>(ScreenshotState.Idle)
        val current: StateFlow<ScreenshotState> = state.asStateFlow()

        fun start(context: Context, consent: Intent, delaySeconds: Int, statusBar: AppStatusBar) {
            context.startForegroundService(
                Intent(context, ScreenshotService::class.java)
                    .setAction(ACTION_START)
                    .putExtra(EXTRA_CONSENT, consent)
                    .putExtra(EXTRA_DELAY, delaySeconds)
                    .putExtra(EXTRA_STATUS_BAR, statusBar.height)
                    .putExtra(EXTRA_STATUS_BAR_TURNED, statusBar.turned)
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
            this is ScreenshotState.Counting || this is ScreenshotState.Capturing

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
