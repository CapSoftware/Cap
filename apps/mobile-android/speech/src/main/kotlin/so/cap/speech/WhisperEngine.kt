package so.cap.speech

import java.io.File
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import so.cap.kit.SpeechEngine
import so.cap.kit.SpeechTokens
import so.cap.kit.Transcript

class SpeechUnavailableException(message: String, cause: Throwable? = null) :
    Exception(message, cause)

class SpeechFailedException(message: String) : Exception(message)

class WhisperEngine
private constructor(
    private var handle: Long,
    override val model: String,
    private val threads: Int,
    private val prompt: String?,
) : SpeechEngine {
    private val lock = Mutex()

    override val id: String = ENGINE_ID

    override suspend fun transcribe(audio: FloatArray, onProgress: (Int) -> Unit): Transcript =
        lock.withLock {
            val current = handle
            check(current != 0L) { "The engine was released" }
            if (audio.isEmpty()) return@withLock Transcript(id, model, LANGUAGE, emptyList())
            val count = coroutineScope {
                val canceller = launch {
                    try {
                        while (true) {
                            onProgress(WhisperNative.progress(current))
                            delay(PROGRESS_INTERVAL)
                        }
                    } finally {
                        WhisperNative.cancel(current)
                    }
                }
                try {
                    withContext(Dispatchers.Default) {
                        WhisperNative.transcribe(current, audio, threads, prompt)
                    }
                } finally {
                    canceller.cancel()
                }
            }
            when {
                count == CANCELLED -> throw CancellationException("Transcription was cancelled")
                count < 0 -> throw SpeechFailedException("Transcription failed")
            }
            val tokens =
                SpeechTokens(
                    text = WhisperNative.text(current) ?: ByteArray(0),
                    layout = WhisperNative.layout(current) ?: IntArray(0),
                    probabilities = WhisperNative.probabilities(current) ?: FloatArray(0),
                )
            Transcript(id, model, LANGUAGE, tokens.words())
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
        private const val PROGRESS_INTERVAL = 500L

        val systemInfo: String
            get() = if (NativeLibrary.load()) WhisperNative.systemInfo() else ""

        val library: String?
            get() = NativeLibrary.name

        fun useBaselineLibraryOnly() {
            NativeLibrary.baselineOnly = true
        }

        suspend fun load(
            file: File,
            model: String,
            threads: Int = defaultThreads(),
            prompt: String? = FILLER_PROMPT,
        ): WhisperEngine {
            if (!NativeLibrary.load()) {
                throw SpeechUnavailableException(
                    "On-device speech is not supported on this device",
                    NativeLibrary.failure,
                )
            }
            var handle = 0L
            try {
                withContext(Dispatchers.IO) { handle = WhisperNative.load(file.absolutePath) }
            } catch (e: CancellationException) {
                if (handle != 0L) WhisperNative.free(handle)
                throw e
            }
            if (handle == 0L) throw SpeechFailedException("The speech model could not be loaded")
            return WhisperEngine(handle, model, threads, prompt)
        }

        fun defaultThreads(): Int = Runtime.getRuntime().availableProcessors().coerceIn(1, 4)
    }
}
