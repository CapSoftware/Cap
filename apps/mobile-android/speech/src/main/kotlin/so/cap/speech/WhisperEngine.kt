package so.cap.speech

import java.io.File
import java.util.concurrent.Executor
import kotlin.coroutines.resume
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.asExecutor
import kotlinx.coroutines.suspendCancellableCoroutine
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import so.cap.kit.HeardWord
import so.cap.kit.Pcm
import so.cap.kit.SpeechCpu
import so.cap.kit.SpeechEngine
import so.cap.kit.SpeechTokens

class SpeechUnavailableException(message: String, cause: Throwable? = null) :
    Exception(message, cause)

class SpeechFailedException(message: String) : Exception(message)

class WhisperEngine
private constructor(
    private var handle: Long,
    override val model: String,
    private val threads: Int,
    private val prompt: String?,
    private val runner: Executor,
) : SpeechEngine {
    private val lock = Mutex()

    override val id: String = ENGINE_ID

    override suspend fun transcribe(audio: FloatArray): List<HeardWord> =
        transcribe(audio, sharing = false)

    suspend fun transcribe(audio: FloatArray, sharing: Boolean): List<HeardWord> = lock.withLock {
        val current = handle
        check(current != 0L) { "The engine was released" }
        if (audio.isEmpty()) return@withLock emptyList()
        WhisperNative.arm(current)
        val result = CompletableDeferred<Int>()
        val cores = Runtime.getRuntime().availableProcessors()
        val threads = if (sharing) SpeechCpu.sharing(threads, cores) else threads
        runner.execute {
            result.complete(
                WhisperNative.transcribe(current, audio, threads, context(audio.size), prompt)
            )
        }
        try {
            suspendCancellableCoroutine { continuation ->
                continuation.invokeOnCancellation { WhisperNative.cancel(current) }
                result.invokeOnCompletion { continuation.resume(Unit) }
            }
        } finally {
            withContext(NonCancellable) { result.await() }
        }
        val count = result.await()
        when {
            count == CANCELLED -> throw CancellationException("Transcription was cancelled")
            count < 0 -> throw SpeechFailedException("Transcription failed")
        }
        SpeechTokens(
                text = WhisperNative.text(current) ?: ByteArray(0),
                layout = WhisperNative.layout(current) ?: IntArray(0),
                probabilities = WhisperNative.probabilities(current) ?: FloatArray(0),
            )
            .words()
    }

    suspend fun release() {
        val current = handle
        if (current != 0L) WhisperNative.cancel(current)
        lock.withLock {
            if (handle != 0L) {
                WhisperNative.free(handle)
                handle = 0L
            }
        }
    }

    companion object {
        const val ENGINE_ID = "whisper.cpp"
        const val LANGUAGE = "en"
        const val FILLER_PROMPT = "Um, so, uh, I was like, hmm, you know, er, thinking."
        private const val CANCELLED = -2
        private const val WHOLE_WINDOW = 0
        private const val SAMPLES_PER_FRAME = 320
        private const val LONGEST_SHORT_CLIP = 16 * Pcm.SPEECH_RATE
        private const val SPARE_FRAMES = 200

        val systemInfo: String
            get() = if (NativeLibrary.load()) WhisperNative.systemInfo() else ""

        val library: String?
            get() = NativeLibrary.name

        val supported: Boolean
            get() = NativeLibrary.load()

        val fastCpu: Boolean
            get() = SpeechCpu.runsWell(NativeLibrary.features)

        fun useBaselineLibraryOnly() {
            NativeLibrary.baselineOnly = true
        }

        suspend fun load(
            file: File,
            model: String,
            threads: Int = defaultThreads(),
            prompt: String? = FILLER_PROMPT,
            runner: Executor = Dispatchers.Default.asExecutor(),
        ): WhisperEngine {
            if (!NativeLibrary.load()) {
                throw SpeechUnavailableException(
                    "On-device speech is not supported on this device",
                    NativeLibrary.failure,
                )
            }
            var handle = 0L
            try {
                withContext(Dispatchers.IO) {
                    handle = WhisperNative.load(file.absolutePath, tiny = model.startsWith("tiny"))
                }
            } catch (e: CancellationException) {
                if (handle != 0L) WhisperNative.free(handle)
                throw e
            }
            if (handle == 0L) throw SpeechFailedException("The speech model could not be loaded")
            return WhisperEngine(handle, model, threads, prompt, runner)
        }

        // Whisper always reads a 30 second window. A short clip needs only part of it, which is
        // what makes the first words quick, but with too little to spare it starts to mishear.
        private fun context(samples: Int): Int =
            if (samples > LONGEST_SHORT_CLIP) WHOLE_WINDOW
            else (samples + SAMPLES_PER_FRAME - 1) / SAMPLES_PER_FRAME + SPARE_FRAMES

        private fun defaultThreads(): Int {
            val cores = Runtime.getRuntime().availableProcessors()
            val speeds =
                List(cores) { core ->
                    runCatching { File(MAX_FREQUENCY.format(core)).readText().trim().toLong() }
                        .getOrNull()
                }
            return SpeechCpu.threads(speeds)
        }

        private const val MAX_FREQUENCY = "/sys/devices/system/cpu/cpu%d/cpufreq/cpuinfo_max_freq"
    }
}
