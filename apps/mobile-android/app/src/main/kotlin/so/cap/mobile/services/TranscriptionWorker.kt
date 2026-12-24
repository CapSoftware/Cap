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
import kotlinx.coroutines.Deferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.async
import kotlinx.coroutines.cancelAndJoin
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import so.cap.kit.HeardWord
import so.cap.kit.Pcm
import so.cap.kit.Silence
import so.cap.kit.SoundLevels
import so.cap.kit.SpeechAnalysis
import so.cap.kit.SpeechBursts
import so.cap.kit.SpeechCleanup
import so.cap.kit.SpeechModel
import so.cap.kit.SpeechPiece
import so.cap.kit.SpeechPieces
import so.cap.kit.SpeechSpool
import so.cap.kit.SpokenWord
import so.cap.kit.Transcript
import so.cap.kit.TranscriptionEstimate
import so.cap.kit.WordTiming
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
    FAILED,
}

class TranscriptionWorker(context: Context, parameters: WorkerParameters) :
    CoroutineWorker(context, parameters) {
    private val services
        get() = (applicationContext as CapApplication).services

    private val projects
        get() = services.studioProjects

    private val projectId: String
        get() = inputData.getString(PROJECT).orEmpty()

    private var started = 0L
    private var saves = 0

    private val elapsed: Double
        get() = (SystemClock.elapsedRealtime() - started) / 1000.0

    override suspend fun doWork(): Result {
        // Without the model only the sound is measured, which is over before a notification is
        // read.
        if (services.speechModels.isInstalled) {
            try {
                setForeground(foreground(null, null))
            } catch (_: IllegalStateException) {}
        }
        setProgress(workDataOf(PHASE to WAITING))
        return running.withLock { analyse() }
    }

    private suspend fun analyse(): Result {
        val before = withContext(Dispatchers.IO) { projects.speech(projectId) }
        val marker = projects.transcribing(projectId)
        if (withContext(Dispatchers.IO) { stoppedInTheSamePlace(marker, before) }) {
            return failed(TranscriptionFailure.CRASHED)
        }
        if (before?.finished == true) {
            withContext(Dispatchers.IO) { projects.speechWanted(projectId).delete() }
            return Result.success()
        }
        return try {
            setProgress(workDataOf(PHASE to LISTENING))
            read(before)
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

    // A run that was killed carries on by itself, unless the last one stopped at this very place:
    // then the recording is what stops it.
    private fun stoppedInTheSamePlace(marker: File, before: SpeechAnalysis?): Boolean {
        if (!marker.exists()) return false
        val place = marker.readText().toDoubleOrNull() ?: 0.0
        marker.delete()
        return (before?.heardUntil ?: 0.0) <= place
    }

    private suspend fun read(before: SpeechAnalysis?) = coroutineScope {
        val spool = SpeechSpool(File(applicationContext.cacheDir, "speech-$id"), Pcm.SPEECH_RATE)
        val grown = Channel<Unit>(Channel.CONFLATED)
        try {
            val sound =
                async(Dispatchers.IO) {
                    AudioDecoder.decode(projects.screen(projectId).absolutePath) {
                        spool.add(it)
                        grown.trySend(Unit)
                    }
                    spool.levels()
                }
            sound.invokeOnCompletion { grown.close() }
            val model = async {
                val (model, file) = model() ?: return@async null
                model to WhisperEngine.load(file, model.id.removePrefix("ggml-"))
            }
            model.invokeOnCompletion { failure -> if (failure != null) sound.cancel() }
            val pauses = async { measured(sound.await()) }
            val loaded = coroutineScope {
                val listening = launch { listen(spool, sound, grown, before) }
                model.await().also { if (it != null) listening.cancelAndJoin() }
            }
            if (loaded == null) {
                save(resumed(pauses.await(), before))
                return@coroutineScope
            }
            try {
                transcribe(loaded.first, loaded.second, spool, sound, grown, pauses, before)
            } finally {
                withContext(NonCancellable) { loaded.second.release() }
            }
        } finally {
            withContext(NonCancellable + Dispatchers.IO) { spool.close() }
        }
    }

    /** Shows where people speak before there is a word to show. */
    private suspend fun listen(
        spool: SpeechSpool,
        sound: Deferred<SoundLevels>,
        grown: Channel<Unit>,
        before: SpeechAnalysis?,
    ) {
        if (before != null) return
        var wanted = FIRST_LISTEN
        while (!sound.isCompleted) {
            grown.receiveCatching()
            val seconds = spool.seconds
            if (seconds < wanted) continue
            save(measured(spool.levels()))
            setProgress(workDataOf(PHASE to LISTENING, SAVED to saves))
            wanted = seconds * 2
        }
    }

    private suspend fun measured(levels: SoundLevels) =
        withContext(Dispatchers.Default) {
            SpeechAnalysis(
                silences = Silence.detect(levels),
                speech = SpeechBursts.find(levels),
                heardUntil = 0.0,
            )
        }

    // The model may still be downloading. Its worker looks for this mark when it finishes, so the
    // mark has to be there before the check.
    private suspend fun model(): Pair<SpeechModel, File>? {
        withContext(Dispatchers.IO) { projects.markSpeechWanted(projectId) }
        val found = services.speechModels.forRun() ?: return null
        withContext(Dispatchers.IO) { projects.speechWanted(projectId).delete() }
        return found
    }

    private suspend fun transcribe(
        model: SpeechModel,
        engine: WhisperEngine,
        spool: SpeechSpool,
        sound: Deferred<SoundLevels>,
        grown: Channel<Unit>,
        pauses: Deferred<SpeechAnalysis>,
        before: SpeechAnalysis?,
    ) {
        val marker = projects.transcribing(projectId)
        val seconds =
            withContext(Dispatchers.IO) { projects.load(projectId) }?.recording?.duration ?: 0.0
        val kept = before?.takeIf { it.transcript?.aligned == true && it.heardUntil != null }
        val words = kept?.transcript?.words.orEmpty().toMutableList()
        val from = kept?.heardUntil ?: 0.0
        var heard = from
        var pieces = 0
        var rate = services.speechModels.preferences.rate(model)
        var pace: Double? = null
        started = SystemClock.elapsedRealtime()
        try {
            withContext(Dispatchers.IO) { projects.markTranscribing(projectId, heard) }
            publish(heard, seconds, rate)
            while (true) {
                val piece = next(spool, sound, grown, heard, SpeechPieces.wanted(pieces)) ?: break
                if (saves == 0 && before == null) {
                    save(measured(spool.levels()))
                    publish(heard, seconds, rate)
                }
                if (piece.duration >= SHORTEST_PIECE) {
                    val spoken =
                        engine.transcribe(
                            withContext(Dispatchers.IO) { spool.read(piece) },
                            sharing = !sound.isCompleted,
                        )
                    words +=
                        withContext(Dispatchers.Default) {
                            SpeechCleanup.collapseRepeats(
                                WordTiming.align(
                                    spoken.map { it.placed(piece) },
                                    spool.levels(),
                                    heard,
                                    piece.until,
                                )
                            )
                        }
                }
                heard = piece.until
                pieces++
                pace = TranscriptionEstimate.rate(elapsed, heard - from)
                rate = pace ?: rate
                val found =
                    if (pauses.isCompleted) pauses.await()
                    else before?.takeIf { it.speech.isNotEmpty() } ?: measured(spool.levels())
                save(found.copy(transcript = engine.transcript(words), heardUntil = heard))
                publish(heard, maxOf(seconds, spool.seconds), rate)
            }
            save(pauses.await().copy(transcript = engine.transcript(words), heardUntil = null))
            pace?.let { services.speechModels.preferences.saveRate(model, it) }
        } finally {
            withContext(NonCancellable + Dispatchers.IO) { marker.delete() }
        }
    }

    private suspend fun next(
        spool: SpeechSpool,
        sound: Deferred<SoundLevels>,
        grown: Channel<Unit>,
        from: Double,
        wanted: Double,
    ): SpeechPiece? {
        while (true) {
            val complete = sound.isCompleted
            if (complete || spool.seconds >= from + wanted) {
                val levels = spool.levels()
                if (complete && from >= levels.duration) return null
                val piece =
                    withContext(Dispatchers.Default) {
                        SpeechPieces.next(levels, from, wanted, complete)
                    }
                if (piece != null || complete) return piece
            }
            grown.receiveCatching()
        }
    }

    private fun HeardWord.placed(piece: SpeechPiece): HeardWord =
        copy(first = piece.sourceTime(first), last = piece.sourceTime(last))

    private fun WhisperEngine.transcript(words: List<SpokenWord>) =
        Transcript(id, model, WhisperEngine.LANGUAGE, words.toList(), aligned = true)

    private fun resumed(sound: SpeechAnalysis, before: SpeechAnalysis?): SpeechAnalysis =
        if (before?.transcript?.aligned != true) sound
        else sound.copy(transcript = before.transcript, heardUntil = before.heardUntil)

    private suspend fun save(analysis: SpeechAnalysis) {
        withContext(Dispatchers.IO) { projects.saveSpeech(projectId, analysis) }
        saves++
    }

    private fun publish(heard: Double, seconds: Double, rate: Double?) {
        val percent = if (seconds > 0) (heard / seconds * 100).toInt().coerceIn(0, 100) else 0
        val left = rate?.let { ceil((seconds - heard).coerceAtLeast(0.0) * it).toLong() }
        setForegroundAsync(foreground(percent, timeLeft(applicationContext.resources, left)))
        setProgressAsync(
            workDataOf(
                PHASE to TRANSCRIBING,
                PERCENT to percent,
                REMAINING to (left ?: UNKNOWN),
                HEARD to heard,
                SAVED to saves,
            )
        )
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
        const val HEARD = "heard"
        const val SAVED = "saved"
        const val UNKNOWN = -1L
        const val FAILURE = "failure"
        const val WAITING = "waiting"
        const val LISTENING = "listening"
        const val TRANSCRIBING = "transcribing"
        private const val PROJECT = "project"
        private const val SHORTEST_PIECE = 0.3
        private const val FIRST_LISTEN = 10.0
        private val running = Mutex()

        fun name(projectId: String) = "transcribe-$projectId"

        fun start(
            workManager: WorkManager,
            projectId: String,
            policy: ExistingWorkPolicy = ExistingWorkPolicy.KEEP,
        ) {
            workManager.enqueueUniqueWork(
                name(projectId),
                policy,
                OneTimeWorkRequestBuilder<TranscriptionWorker>()
                    .setInputData(workDataOf(PROJECT to projectId))
                    .addTag(TAG)
                    .build(),
            )
        }
    }
}
