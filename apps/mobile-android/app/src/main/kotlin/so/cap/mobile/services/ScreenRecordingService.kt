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
import java.time.LocalDateTime
import java.time.format.DateTimeFormatter
import java.time.format.FormatStyle
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import so.cap.kit.RecordedSegment
import so.cap.kit.RecordingJob
import so.cap.kit.RecordingTrack
import so.cap.kit.RecordingUploads
import so.cap.media.CaptureClock
import so.cap.media.MicrophoneCapture
import so.cap.media.ScreenCapture
import so.cap.media.ScreenSize
import so.cap.media.Segment
import so.cap.media.SegmentTrack
import so.cap.media.SegmentWriter
import so.cap.media.SegmentWriterException
import so.cap.media.VideoFormat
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
    private class Recording(
        val job: RecordingJob,
        val writer: SegmentWriter,
        val capture: ScreenCapture,
        val audio: MicrophoneCapture?,
    )

    private val services
        get() = (application as CapApplication).services

    private val main = Handler(Looper.getMainLooper())
    private val notifications
        get() = services.notifications

    private var startedAt = 0L
    private var projection: MediaProjection? = null
    private var recording: Recording? = null

    private val projectionStopped =
        object : MediaProjection.Callback() {
            override fun onStop() = finish()
        }

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        when (intent?.action) {
            ACTION_START -> start(intent)
            ACTION_STOP -> finish()
        }
        return START_NOT_STICKY
    }

    private fun start(intent: Intent) {
        if (projection != null) return
        val consent = IntentCompat.getParcelableExtra(intent, EXTRA_CONSENT, Intent::class.java)
        val microphone =
            intent.getBooleanExtra(EXTRA_MICROPHONE, false) &&
                checkSelfPermission(Manifest.permission.RECORD_AUDIO) ==
                    PackageManager.PERMISSION_GRANTED
        startedAt = System.currentTimeMillis()
        startForeground(
            NOTIFICATION_ID,
            notifications.recording(startedAt, withCamera = false, stopping = false),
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
        started.registerCallback(projectionStopped, main)
        projection = started
        val userId = services.vault.credentials?.userId ?: return end()
        val size = ScreenSize.of(this)
        val job =
            RecordingJob(
                userId = userId,
                title =
                    "Screen Recording " +
                        LocalDateTime.now()
                            .format(
                                DateTimeFormatter.ofLocalizedDateTime(
                                    FormatStyle.MEDIUM,
                                    FormatStyle.SHORT,
                                )
                            ),
                format = RecordingJob.Format(size.width, size.height, FPS),
                organizationId = null,
                folderId = null,
                hasAudio = true,
            )
        val uploads = services.recordingUploads
        val writer =
            try {
                SegmentWriter(
                    uploads.directory(job.id),
                    VideoFormat(
                        size.width,
                        size.height,
                        FPS,
                        VideoFormat.screenBitrate(size.width, size.height),
                    ),
                    audio = true,
                    onSegment = { uploads.add(it.recorded(), job.id) },
                    onFailure = { main.post(::finish) },
                )
            } catch (_: SegmentWriterException) {
                uploads.discard(job.id)
                return end()
            }
        RecordingUploads.markActive(job.id, true)
        uploads.begin(job)
        val capture =
            ScreenCapture(
                started,
                size,
                resources.configuration.densityDpi,
                FPS,
                writer.inputSurface,
            ) {
                main.post(::finish)
            }
        val audio =
            if (microphone) MicrophoneCapture(writer::appendAudio)
            else ScreenCapture.appAudio(started, writer::appendAudio)
        recording = Recording(job, writer, capture, audio.takeIf { it.start() })
        state.value = ScreenRecordingState.Recording(startedAt)
    }

    private fun finish() {
        val current = recording ?: return end()
        recording = null
        notifications.post(
            NOTIFICATION_ID,
            notifications.recording(startedAt, withCamera = false, stopping = true),
        )
        current.audio?.stop()
        val stopUs = CaptureClock.nowUs()
        current.capture.stop {
            current.writer.finish(stopUs) { result -> main.post { conclude(current.job, result) } }
        }
        releaseProjection()
    }

    private fun conclude(job: RecordingJob, result: Result<Double>) {
        val uploads = services.recordingUploads
        val duration = result.getOrElse { uploads.job(job.id)?.recordedDuration ?: 0.0 }
        RecordingUploads.markActive(job.id, false)
        uploads.finish(job.id, duration)
        RecordingUploadWorker.enqueue(this)
        end()
    }

    private fun releaseProjection() {
        projection?.let {
            it.unregisterCallback(projectionStopped)
            it.stop()
        }
        projection = null
    }

    private fun end() {
        releaseProjection()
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
        private const val FPS = 30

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
            context.startService(stopIntent(context))
        }

        internal fun stopIntent(context: Context): Intent =
            Intent(context, ScreenRecordingService::class.java).setAction(ACTION_STOP)
    }
}

private fun Segment.recorded() =
    RecordedSegment(
        when (track) {
            SegmentTrack.VIDEO -> RecordingTrack.VIDEO
            SegmentTrack.AUDIO -> RecordingTrack.AUDIO
        },
        index,
        duration,
        bytes,
    )
