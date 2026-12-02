package so.cap.mobile

import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import java.io.File
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import so.cap.kit.Pcm
import so.cap.speech.AudioDecoder
import so.cap.speech.WhisperEngine

@RunWith(AndroidJUnit4::class)
class SpeechEngineTest {
    private val app = ApplicationProvider.getApplicationContext<CapApplication>()

    @Test
    fun theOnDeviceModelTranscribesASpokenClipWithWordTimings() = runBlocking {
        val models = app.services.speechModels
        val model = models.store.verified(models.model) ?: models.store.download(models.model)
        val clip = File(app.cacheDir, "hello.wav")
        InstrumentationRegistry.getInstrumentation().context.assets.open("speech/hello.wav").use {
            input ->
            clip.outputStream().use { input.copyTo(it) }
        }

        val audio = AudioDecoder.decode(clip.path)
        val engine = WhisperEngine.load(model, models.model.id.removePrefix("ggml-"))
        val transcript =
            try {
                engine.transcribe(audio)
            } finally {
                engine.release()
                clip.delete()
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
}
