package so.cap.mobile.services

import android.content.Context
import android.content.pm.ServiceInfo
import android.os.Build
import android.os.SystemClock
import androidx.work.CoroutineWorker
import androidx.work.ExistingWorkPolicy
import androidx.work.ForegroundInfo
import androidx.work.OneTimeWorkRequestBuilder
import androidx.work.WorkManager
import androidx.work.WorkerParameters
import androidx.work.workDataOf
import java.io.File
import java.io.IOException
import kotlin.math.ceil
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import so.cap.kit.Pcm
import so.cap.kit.Silence
import so.cap.kit.SpeechAnalysis
import so.cap.kit.SpeechModel
import so.cap.kit.SpeechModelChoice
import so.cap.kit.Transcript
import so.cap.kit.TranscriptionEstimate
import so.cap.mobile.CapApplication
import so.cap.mobile.app.SpeechModelCheckException
import so.cap.mobile.features.studio.timeLeft
import so.cap.speech.AudioDecoder
import so.cap.speech.NoAudioTrackException
import so.cap.speech.SpeechFailedException
import so.cap.speech.SpeechUnavailableException
import so.cap.speech.WhisperEngine

enum class TranscriptionFailure {
    CRASHED,
    NO_AUDIO,
    UNSUPPORTED,
    MODEL,
    TOO_LONG,
    FAILED,
}

class TranscriptionWorker(context: Context, parameters: WorkerParameters) :
    CoroutineWorker(context, parameters) {
    private val services
        get() = (applicationContext as CapApplication).services

    private val projectId: String
        get() = inputData.getString(PROJECT).orEmpty()

    private var started = 0L

    private val elapsed: Double
        get() = (SystemClock.elapsedRealtime() - started) / 1000.0

    override suspend fun doWork(): Result {
        try {
            setForeground(foreground(null, null))
        } catch (_: IllegalStateException) {}
        setProgress(workDataOf(PHASE to WAITING))
        return running.withLock { analyse() }
    }

    private suspend fun analyse(): Result {
        started = SystemClock.elapsedRealtime()
        val projects = services.studioProjects
        val marker = projects.transcribing(projectId)
        if (withContext(Dispatchers.IO) { marker.delete() }) {
            return failed(TranscriptionFailure.CRASHED)
        }
        return try {
            setProgress(workDataOf(PHASE to LISTENING))
            val seconds =
                withContext(Dispatchers.IO) { projects.load(projectId) }?.recording?.duration
            if (seconds != null && !fitsInMemory(seconds))
                return failed(TranscriptionFailure.TOO_LONG)
            val audio = AudioDecoder.decode(projects.screen(projectId).absolutePath)
            val silences =
                withContext(Dispatchers.Default) { Silence.detect(audio, Pcm.SPEECH_RATE) }
            val previous = withContext(Dispatchers.IO) { projects.speech(projectId) }
            withContext(Dispatchers.IO) {
                projects.saveSpeech(projectId, SpeechAnalysis(silences, previous?.transcript))
            }
            val (model, file) =
                services.speechModels.forRun(audio.size.toDouble() / Pcm.SPEECH_RATE)
                    ?: return Result.success()
            val transcript =
                try {
                    withContext(Dispatchers.IO) { projects.markTranscribing(projectId) }
                    transcribe(model, file, audio)
                } finally {
                    withContext(NonCancellable + Dispatchers.IO) { marker.delete() }
                }
            withContext(Dispatchers.IO) {
                projects.saveSpeech(projectId, SpeechAnalysis(silences, transcript))
            }
            Result.success()
        } catch (_: NoAudioTrackException) {
            failed(TranscriptionFailure.NO_AUDIO)
        } catch (_: SpeechUnavailableException) {
            failed(TranscriptionFailure.UNSUPPORTED)
        } catch (_: SpeechModelCheckException) {
            failed(TranscriptionFailure.MODEL)
        } catch (_: SpeechFailedException) {
            failed(TranscriptionFailure.FAILED)
        } catch (_: IOException) {
            failed(TranscriptionFailure.FAILED)
        }
    }

    private suspend fun transcribe(
        model: SpeechModel,
        file: File,
        audio: FloatArray,
    ): Transcript {
        val preferences = services.speechModels.preferences
        val audioSeconds = audio.size.toDouble() / Pcm.SPEECH_RATE
        val rate = preferences.rate(model)
        var percent = 0
        var shown: Pair<Int, Long>? = null
        fun publish() {
            val left =
                TranscriptionEstimate.remaining(rate, audioSeconds, elapsed)?.let {
                    ceil(it).toLong()
                } ?: UNKNOWN
            val next = percent to left
            if (next == shown) return
            shown = next
            setForegroundAsync(
                foreground(
                    percent,
                    timeLeft(applicationContext.resources, left.takeIf { it != UNKNOWN }),
                )
            )
            setProgressAsync(
                workDataOf(PHASE to TRANSCRIBING, PERCENT to percent, REMAINING to left)
            )
        }
        publish()
        val engine = WhisperEngine.load(file, model.id.removePrefix("ggml-"))
        val transcript =
            try {
                engine.transcribe(audio) {
                    percent = it
                    publish()
                }
            } finally {
                withContext(NonCancellable) { engine.release() }
            }
        TranscriptionEstimate.rate(elapsed, audioSeconds)?.let { preferences.saveRate(model, it) }
        return transcript
    }

    private fun fitsInMemory(seconds: Double): Boolean {
        if (seconds > SpeechModelChoice.LONGEST_SECONDS) return false
        val runtime = Runtime.getRuntime()
        val free = runtime.maxMemory() - (runtime.totalMemory() - runtime.freeMemory())
        return seconds * Pcm.SPEECH_RATE * Float.SIZE_BYTES * 2 < free
    }

    private fun failed(failure: TranscriptionFailure) =
        Result.failure(workDataOf(FAILURE to failure.name))

    private fun foreground(percent: Int?, timeLeft: String?): ForegroundInfo =
        ForegroundInfo(
            projectId.hashCode(),
            services.notifications.transcribing(
                percent,
                timeLeft,
                WorkManager.getInstance(applicationContext).createCancelPendingIntent(id),
            ),
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.VANILLA_ICE_CREAM) {
                ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PROCESSING
            } else {
                ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC
            },
        )

    companion object {
        const val TAG = "transcription"
        const val PHASE = "phase"
        const val PERCENT = "percent"
        const val REMAINING = "remaining"
        const val UNKNOWN = -1L
        const val FAILURE = "failure"
        const val WAITING = "waiting"
        const val LISTENING = "listening"
        const val TRANSCRIBING = "transcribing"
        private const val PROJECT = "project"
        private val running = Mutex()

        fun name(projectId: String) = "transcribe-$projectId"

        fun start(workManager: WorkManager, projectId: String) {
            workManager.enqueueUniqueWork(
                name(projectId),
                ExistingWorkPolicy.KEEP,
                OneTimeWorkRequestBuilder<TranscriptionWorker>()
                    .setInputData(workDataOf(PROJECT to projectId))
                    .addTag(TAG)
                    .build(),
            )
        }
    }
}
