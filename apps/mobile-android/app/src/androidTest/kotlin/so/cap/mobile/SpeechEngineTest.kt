package so.cap.mobile

import android.os.Build
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import java.io.File
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.atomic.AtomicBoolean
import kotlin.concurrent.thread
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import so.cap.kit.Pcm
import so.cap.kit.SpeechCpu
import so.cap.speech.AudioDecoder
import so.cap.speech.WhisperEngine

@RunWith(AndroidJUnit4::class)
class SpeechEngineTest {
    @get:Rule(order = FreshAppState.OUTERMOST) val fresh = FreshAppState()

    private val app = ApplicationProvider.getApplicationContext<CapApplication>()

    @Test
    fun theOnDeviceModelTranscribesASpokenClipWithWordTimings() = runBlocking {
        val models = app.services.speechModels
        val model = models.installFromFixture()
        val clip = File(app.cacheDir, "hello.wav")
        InstrumentationRegistry.getInstrumentation().context.assets.open("speech/hello.wav").use {
            input ->
            clip.outputStream().use { input.copyTo(it) }
        }

        val baseline =
            InstrumentationRegistry.getArguments().getString("speechLibrary") == "baseline"
        if (baseline) WhisperEngine.useBaselineLibraryOnly()
        val audio = AudioDecoder.decode(clip.path)
        val engine = WhisperEngine.load(model, models.model.id.removePrefix("ggml-"))
        val transcript =
            try {
                engine.transcribe(audio)
            } finally {
                engine.release()
                clip.delete()
            }

        if (baseline) assertEquals(SpeechCpu.BASELINE_LIBRARY, WhisperEngine.library)
        if (Build.SUPPORTED_ABIS.first() == "arm64-v8a") {
            assertEquals(
                WhisperEngine.systemInfo,
                WhisperEngine.library == SpeechCpu.LIBRARY,
                "DOTPROD = 1" in WhisperEngine.systemInfo,
            )
        }
        val seconds = audio.size.toDouble() / Pcm.SPEECH_RATE
        assertEquals(2.57, seconds, 0.05)
        val words = transcript.words.map { it.text.lowercase().trim { !it.isLetter() } }
        assertTrue(transcript.text, words.containsAll(listOf("hello", "from", "quick", "test")))
        assertTrue(
            transcript.text,
            transcript.words.all { it.start >= 0 && it.end <= seconds + 0.1 },
        )
        assertTrue(
            transcript.text,
            transcript.words.zipWithNext().all { (a, b) -> a.start <= b.start },
        )
        assertTrue(transcript.text, transcript.words.all { it.end >= it.start })
    }

    @Test
    fun aCancelThatArrivesBeforeWhisperStartsStopsTheRun() = runBlocking {
        val models = app.services.speechModels
        val model = models.installFromFixture()
        val clip = File(app.cacheDir, "hello.wav")
        InstrumentationRegistry.getInstrumentation().context.assets.open("speech/hello.wav").use {
            input ->
            clip.outputStream().use { input.copyTo(it) }
        }
        val audio = AudioDecoder.decode(clip.path)
        clip.delete()
        val long = FloatArray(audio.size * 40) { audio[it % audio.size] }
        val held = LinkedBlockingQueue<Runnable>()
        val holding = AtomicBoolean(true)
        val engine =
            WhisperEngine.load(
                model,
                models.model.id.removePrefix("ggml-"),
                runner = { work -> if (holding.get()) held.put(work) else thread { work.run() } },
            )
        try {
            var progress = -1
            val run = async(Dispatchers.Default) { engine.transcribe(long) { progress = it } }
            val native = held.take()
            holding.set(false)
            run.cancel()
            thread { native.run() }

            assertTrue(runCatching { run.await() }.exceptionOrNull() is CancellationException)
            assertEquals(0, progress)
            assertTrue(engine.transcribe(audio).words.isNotEmpty())
        } finally {
            engine.release()
        }
    }
}
