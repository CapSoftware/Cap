package so.cap.mobile.services

import android.Manifest
import android.app.Activity
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.content.pm.ServiceInfo
import android.media.projection.MediaProjection
import android.media.projection.MediaProjectionManager
import android.os.Build
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import androidx.activity.result.contract.ActivityResultContract
import androidx.core.content.IntentCompat
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import so.cap.mobile.CapApplication

class ScreenCaptureConsent : ActivityResultContract<Unit, Intent?>() {
    override fun createIntent(context: Context, input: Unit): Intent =
        context.getSystemService(MediaProjectionManager::class.java).createScreenCaptureIntent()

    override fun parseResult(resultCode: Int, intent: Intent?): Intent? = intent.takeIf {
        resultCode == Activity.RESULT_OK
    }
}

sealed interface ScreenRecordingState {
    data object Idle : ScreenRecordingState

    data class Recording(val startedAt: Long) : ScreenRecordingState
}

class ScreenRecordingService : Service() {
    private var projection: MediaProjection? = null

    private val projectionStopped =
        object : MediaProjection.Callback() {
            override fun onStop() = end()
        }

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        when (intent?.action) {
            ACTION_START -> start(intent)
            ACTION_STOP -> end()
        }
        return START_NOT_STICKY
    }

    override fun onDestroy() {
        end()
        super.onDestroy()
    }

    private fun start(intent: Intent) {
        if (projection != null) return
        val consent = IntentCompat.getParcelableExtra(intent, EXTRA_CONSENT, Intent::class.java)
        val microphone =
            intent.getBooleanExtra(EXTRA_MICROPHONE, false) &&
                checkSelfPermission(Manifest.permission.RECORD_AUDIO) ==
                    PackageManager.PERMISSION_GRANTED
        val startedAt = System.currentTimeMillis()
        startForeground(
            NOTIFICATION_ID,
            (application as CapApplication)
                .services
                .notifications
                .recording(startedAt, withCamera = false, stopping = false),
            if (microphone && Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PROJECTION or
                    ServiceInfo.FOREGROUND_SERVICE_TYPE_MICROPHONE
            } else {
                ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PROJECTION
            },
        )
        val started =
            consent?.let {
                getSystemService(MediaProjectionManager::class.java)
                    .getMediaProjection(Activity.RESULT_OK, it)
            } ?: return end()
        started.registerCallback(projectionStopped, Handler(Looper.getMainLooper()))
        projection = started
        state.value = ScreenRecordingState.Recording(startedAt)
    }

    private fun end() {
        projection?.let {
            it.unregisterCallback(projectionStopped)
            it.stop()
        }
        projection = null
        state.value = ScreenRecordingState.Idle
        stopForeground(STOP_FOREGROUND_REMOVE)
        stopSelf()
    }

    companion object {
        private const val ACTION_START = "so.cap.mobile.screen-recording.start"
        private const val ACTION_STOP = "so.cap.mobile.screen-recording.stop"
        private const val EXTRA_CONSENT = "consent"
        private const val EXTRA_MICROPHONE = "microphone"
        private const val NOTIFICATION_ID = 3

        private val state = MutableStateFlow<ScreenRecordingState>(ScreenRecordingState.Idle)
        val current: StateFlow<ScreenRecordingState> = state.asStateFlow()

        fun start(context: Context, consent: Intent, microphone: Boolean) {
            context.startForegroundService(
                Intent(context, ScreenRecordingService::class.java)
                    .setAction(ACTION_START)
                    .putExtra(EXTRA_CONSENT, consent)
                    .putExtra(EXTRA_MICROPHONE, microphone)
            )
        }

        fun stop(context: Context) {
            if (state.value == ScreenRecordingState.Idle) return
            context.startService(
                Intent(context, ScreenRecordingService::class.java).setAction(ACTION_STOP)
            )
        }
    }
}
