package so.cap.mobile

import android.app.Application
import android.opengl.EGL14
import android.opengl.EGLConfig
import android.opengl.EGLContext
import android.opengl.EGLExt
import android.opengl.EGLSurface
import android.opengl.GLES20
import android.os.Bundle
import android.view.Surface
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.viewModels
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.material3.Button
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.unit.dp
import androidx.lifecycle.ViewModel
import java.time.LocalDateTime
import java.time.format.DateTimeFormatter
import java.util.concurrent.Executors
import kotlin.math.PI
import kotlin.math.sin
import kotlin.time.Duration
import kotlin.time.Duration.Companion.minutes
import kotlin.time.Duration.Companion.seconds
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.asCoroutineDispatcher
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import so.cap.kit.RecordedSegment
import so.cap.kit.RecordingJob
import so.cap.kit.RecordingTrack
import so.cap.kit.RecordingUploads
import so.cap.media.SegmentFolder
import so.cap.media.SegmentTrack
import so.cap.media.SegmentWriter
import so.cap.media.SegmentWriterException
import so.cap.media.VideoFormat
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.services.RecordingUploadWorker

class PatternRecorderActivity : ComponentActivity() {
    private val model: PatternRecorderModel by viewModels()

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        val uploads = (application as CapApplication).services.recordingUploads
        setContent {
            CapTheme {
                Surface(Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
                    Column(
                        modifier =
                            Modifier.windowInsetsPadding(WindowInsets.safeDrawing).padding(24.dp),
                        verticalArrangement = Arrangement.spacedBy(16.dp),
                    ) {
                        Text("Test pattern recorder", style = CapType.panelHeading)
                        val recording = model.recording
                        if (recording == null) {
                            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                                for (length in LENGTHS) {
                                    Button(
                                        onClick = { model.start(application, uploads, length) }
                                    ) {
                                        Text(length.toString())
                                    }
                                }
                            }
                        } else {
                            Text("Recording for ${recording.length}")
                            OutlinedButton(onClick = model::stop) { Text("Stop") }
                        }
                        Text(model.status, fontFamily = FontFamily.Monospace)
                        val jobId = model.jobId
                        if (jobId != null) {
                            OutlinedButton(onClick = { model.describe(uploads, jobId) }) {
                                Text("Refresh")
                            }
                        }
                    }
                }
            }
        }
    }

    companion object {
        private val LENGTHS = listOf(10.seconds, 2.minutes, 6.minutes)
    }
}

class PatternRecorderModel : ViewModel() {
    class Recording(val length: Duration) {
        @Volatile var stopped = false
    }

    var recording: Recording? by mutableStateOf(null)
        private set

    var jobId: String? by mutableStateOf(null)
        private set

    var status by mutableStateOf("")
        private set

    private val scope =
        CoroutineScope(
            SupervisorJob() + Executors.newSingleThreadExecutor().asCoroutineDispatcher()
        )

    fun start(application: Application, uploads: RecordingUploads, length: Duration) {
        val services = (application as CapApplication).services
        val userId = services.vault.credentials?.userId
        if (userId == null) {
            status = "Sign in first."
            return
        }
        val stamp = LocalDateTime.now().format(DateTimeFormatter.ofPattern("yyyy-MM-dd HH.mm.ss"))
        val job =
            RecordingJob(
                userId = userId,
                title = "Test pattern $stamp",
                format = RecordingJob.Format(WIDTH, HEIGHT, FPS),
                organizationId = null,
                folderId = null,
                hasAudio = true,
            )
        jobId = job.id
        status = "Recording ${job.id}"
        val current = Recording(length)
        recording = current
        scope.launch {
            RecordingUploads.markActive(job.id, true)
            uploads.begin(job)
            val writer =
                try {
                    SegmentWriter(
                        SegmentFolder(uploads.directory(job.id)),
                        VideoFormat(WIDTH, HEIGHT, FPS, VideoFormat.CAMERA_BITRATE),
                        audio = true,
                        onSegment = { segment ->
                            val track =
                                when (segment.track) {
                                    SegmentTrack.VIDEO -> RecordingTrack.VIDEO
                                    SegmentTrack.AUDIO -> RecordingTrack.AUDIO
                                }
                            uploads.add(
                                RecordedSegment(
                                    track,
                                    segment.index,
                                    segment.duration,
                                    segment.bytes,
                                ),
                                job.id,
                            )
                        },
                        onFailure = { failure -> status = failure.message.orEmpty() },
                    )
                } catch (failure: SegmentWriterException) {
                    uploads.discard(job.id)
                    RecordingUploads.markActive(job.id, false)
                    status = failure.message.orEmpty()
                    recording = null
                    return@launch
                }
            val pattern = PatternSurface(writer.inputSurface)
            val startNs = System.nanoTime()
            var frame = 0
            var audioFrames = 0L
            while (!current.stopped && frame < length.inWholeSeconds * FPS) {
                val timeNs = startNs + frame * 1_000_000_000L / FPS
                delay(((timeNs - System.nanoTime()) / 1_000_000).coerceAtLeast(0))
                pattern.draw(frame, timeNs)
                val untilFrames = (frame + 1L) * SAMPLE_RATE / FPS
                val timeUs = startNs / 1_000 + audioFrames * 1_000_000 / SAMPLE_RATE
                writer.appendAudio(tone(audioFrames, (untilFrames - audioFrames).toInt()), timeUs)
                audioFrames = untilFrames
                frame++
            }
            val finished = CompletableDeferred<Result<Double>>()
            writer.finish { finished.complete(it) }
            val result = finished.await()
            pattern.release()
            val unfinished =
                (result.exceptionOrNull() as? SegmentWriterException)?.takeIf {
                    it.reason == SegmentWriterException.Reason.UNFINISHED && it.keptSeconds > 0
                }
            val duration = result.getOrNull() ?: unfinished?.keptSeconds
            if (duration == null) {
                uploads.discard(job.id)
                RecordingUploads.markActive(job.id, false)
                status = result.exceptionOrNull()?.message.orEmpty()
            } else {
                uploads.finish(job.id, duration)
                RecordingUploads.markActive(job.id, false)
                RecordingUploadWorker.enqueue(application)
                status =
                    if (unfinished == null) "Finished ${job.id}, $duration s"
                    else "Couldn't finish saving, ${duration.toInt()} s kept"
            }
            recording = null
        }
    }

    fun stop() {
        recording?.stopped = true
    }

    fun describe(uploads: RecordingUploads, jobId: String) {
        val job = uploads.job(jobId)
        status =
            if (job == null) {
                "Job $jobId is gone."
            } else {
                listOfNotNull(
                        "phase ${job.phase.rawValue}",
                        "uploaded ${job.uploadedBytes} of ${job.totalBytes} bytes",
                        "segments ${job.segments.size}",
                        job.durationSeconds?.let { "duration $it s" },
                        job.shareUrl,
                        job.failure,
                    )
                    .joinToString("\n")
            }
    }

    override fun onCleared() {
        stop()
    }

    private fun tone(from: Long, frames: Int): ByteArray {
        val pcm = ByteArray(frames * BYTES_PER_FRAME)
        for (index in 0 until frames) {
            val seconds = (from + index).toDouble() / SAMPLE_RATE
            val value = (8_000 * sin(2 * PI * 440 * seconds)).toInt()
            pcm[index * 2] = value.toByte()
            pcm[index * 2 + 1] = (value shr 8).toByte()
        }
        return pcm
    }

    private companion object {
        const val WIDTH = 720
        const val HEIGHT = 1280
        const val FPS = 30
        const val SAMPLE_RATE = 48_000
        const val BYTES_PER_FRAME = 2
    }
}

private class PatternSurface(surface: Surface) {
    private val display = EGL14.eglGetDisplay(EGL14.EGL_DEFAULT_DISPLAY)
    private val context: EGLContext
    private val target: EGLSurface
    private val width: Int
    private val height: Int

    init {
        val version = IntArray(2)
        check(EGL14.eglInitialize(display, version, 0, version, 1))
        val attributes =
            intArrayOf(
                EGL14.EGL_RED_SIZE,
                8,
                EGL14.EGL_GREEN_SIZE,
                8,
                EGL14.EGL_BLUE_SIZE,
                8,
                EGL14.EGL_ALPHA_SIZE,
                8,
                EGL14.EGL_RENDERABLE_TYPE,
                EGL14.EGL_OPENGL_ES2_BIT,
                EGLExt.EGL_RECORDABLE_ANDROID,
                1,
                EGL14.EGL_NONE,
            )
        val configs = arrayOfNulls<EGLConfig>(1)
        val count = IntArray(1)
        check(
            EGL14.eglChooseConfig(display, attributes, 0, configs, 0, 1, count, 0) && count[0] > 0
        )
        context =
            EGL14.eglCreateContext(
                display,
                configs[0],
                EGL14.EGL_NO_CONTEXT,
                intArrayOf(EGL14.EGL_CONTEXT_CLIENT_VERSION, 2, EGL14.EGL_NONE),
                0,
            )
        target =
            EGL14.eglCreateWindowSurface(
                display,
                configs[0],
                surface,
                intArrayOf(EGL14.EGL_NONE),
                0,
            )
        check(EGL14.eglMakeCurrent(display, target, target, context))
        val size = IntArray(1)
        EGL14.eglQuerySurface(display, target, EGL14.EGL_WIDTH, size, 0)
        width = size[0]
        EGL14.eglQuerySurface(display, target, EGL14.EGL_HEIGHT, size, 0)
        height = size[0]
    }

    fun draw(frame: Int, presentationTimeNs: Long) {
        GLES20.glViewport(0, 0, width, height)
        GLES20.glDisable(GLES20.GL_SCISSOR_TEST)
        GLES20.glClearColor(0.08f, 0.1f, 0.28f, 1f)
        GLES20.glClear(GLES20.GL_COLOR_BUFFER_BIT)
        GLES20.glEnable(GLES20.GL_SCISSOR_TEST)
        val bar = (width / 8).coerceAtLeast(1)
        GLES20.glScissor((frame * 6) % (width - bar).coerceAtLeast(1), 0, bar, height)
        GLES20.glClearColor(1f, 0.8f, 0f, 1f)
        GLES20.glClear(GLES20.GL_COLOR_BUFFER_BIT)
        val block = (height / 10).coerceAtLeast(1)
        GLES20.glScissor(0, (frame * 10) % (height - block).coerceAtLeast(1), width / 3, block)
        GLES20.glClearColor(0.9f, 0.1f, 0.2f, 1f)
        GLES20.glClear(GLES20.GL_COLOR_BUFFER_BIT)
        EGLExt.eglPresentationTimeANDROID(display, target, presentationTimeNs)
        check(EGL14.eglSwapBuffers(display, target))
    }

    fun release() {
        EGL14.eglMakeCurrent(
            display,
            EGL14.EGL_NO_SURFACE,
            EGL14.EGL_NO_SURFACE,
            EGL14.EGL_NO_CONTEXT,
        )
        EGL14.eglDestroySurface(display, target)
        EGL14.eglDestroyContext(display, context)
        EGL14.eglTerminate(display)
    }
}
