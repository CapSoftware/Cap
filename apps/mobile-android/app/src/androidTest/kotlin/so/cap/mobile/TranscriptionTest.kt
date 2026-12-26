package so.cap.mobile

import android.Manifest
import android.app.Notification
import android.app.NotificationManager
import android.os.Build
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import androidx.work.ExistingWorkPolicy
import androidx.work.WorkInfo
import androidx.work.WorkManager
import java.io.File
import java.io.RandomAccessFile
import java.nio.ByteBuffer
import java.nio.ByteOrder
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.mapNotNull
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import so.cap.kit.Pcm
import so.cap.kit.StudioProject
import so.cap.kit.StudioRecording
import so.cap.kit.StudioTrack
import so.cap.mobile.app.SpeechModelStatus
import so.cap.mobile.services.TranscriptionFailure
import so.cap.mobile.services.TranscriptionWorker
import so.cap.speech.AudioDecoder

@RunWith(AndroidJUnit4::class)
class TranscriptionTest {
    @get:Rule(order = FreshAppState.OUTERMOST) val fresh = FreshAppState()

    private val app = ApplicationProvider.getApplicationContext<CapApplication>()
    private val projects = app.services.studioProjects
    private val workManager = WorkManager.getInstance(app)

    @Before
    fun installTheModel() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            InstrumentationRegistry.getInstrumentation()
                .uiAutomation
                .grantRuntimePermission(app.packageName, Manifest.permission.POST_NOTIFICATIONS)
        }
        val models = app.services.speechModels
        runBlocking { models.installFromFixture() }
        models.refresh()
        projects.removeAll()
    }

    @After
    fun removeProjects() {
        workManager.cancelAllWorkByTag(TranscriptionWorker.TAG)
        projects.removeAll()
    }

    @Test
    fun aRecordingIsTranscribedInAForegroundWorkerAndSavedBesideItsProject() {
        val id = project(repeats = 1)
        TranscriptionWorker.start(workManager, id)

        val finished = finished(id)

        assertEquals(WorkInfo.State.SUCCEEDED, finished.state)
        val transcript = checkNotNull(projects.speech(id)?.transcript)
        val words = transcript.words.map { it.text.lowercase().trim { !it.isLetter() } }
        assertTrue(transcript.text, words.containsAll(listOf("hello", "from", "quick", "test")))
        assertTrue(checkNotNull(projects.speech(id)).finished)
        assertFalse(projects.transcribing(id).exists())
    }

    @Test
    fun aRecordingWaitsForTheModelAndIsReadAsSoonAsItArrives() {
        val models = app.services.speechModels
        runBlocking { models.delete() }
        val id = project(repeats = 1)
        TranscriptionWorker.start(workManager, id)
        assertEquals(WorkInfo.State.SUCCEEDED, finished(id).state)
        val waiting = checkNotNull(projects.speech(id))
        assertNull(waiting.transcript)
        assertTrue(waiting.speech.isNotEmpty())
        assertEquals(listOf(id), projects.wantingSpeech())

        runBlocking { models.installFromFixture() }
        models.refresh()
        TranscriptionWorker.start(workManager, id, ExistingWorkPolicy.APPEND_OR_REPLACE)
        runBlocking {
            workManager.getWorkInfosForUniqueWorkFlow(TranscriptionWorker.name(id)).first { runs ->
                runs.size == 2 && runs.all { it.state.isFinished }
            }
        }

        assertTrue(checkNotNull(projects.speech(id)).finished)
        assertEquals(emptyList<String>(), projects.wantingSpeech())
    }

    @Test
    fun aRunThatWasKilledCarriesOnFromTheLastWordsItSaved() {
        val id = project(repeats = 8)
        TranscriptionWorker.start(workManager, id)
        runBlocking {
            workManager
                .getWorkInfosForUniqueWorkFlow(TranscriptionWorker.name(id))
                .mapNotNull { it.singleOrNull() }
                .first {
                    it.state.isFinished || it.progress.getDouble(TranscriptionWorker.HEARD, 0.0) > 0
                }
        }
        workManager.cancelUniqueWork(TranscriptionWorker.name(id))
        assertEquals(WorkInfo.State.CANCELLED, finished(id).state)
        val partial = checkNotNull(projects.speech(id))
        val first = checkNotNull(partial.transcript).words
        assertTrue(first.isNotEmpty())
        projects.markTranscribing(id, from = 0.0)

        TranscriptionWorker.start(workManager, id)
        assertEquals(WorkInfo.State.SUCCEEDED, finished(id).state)

        val whole = checkNotNull(projects.speech(id)?.transcript).words
        assertEquals(first, whole.take(first.size))
        assertTrue(whole.size > first.size)
        assertTrue(whole.zipWithNext().all { (a, b) -> a.end <= b.start })
    }

    @Test
    fun cancellingStopsTheRunAndTranscribingAgainStraightAwayStillWorks() {
        val id = project(repeats = 20)
        TranscriptionWorker.start(workManager, id)
        val transcribing = runBlocking {
            workManager
                .getWorkInfosForUniqueWorkFlow(TranscriptionWorker.name(id))
                .mapNotNull { it.singleOrNull() }
                .first {
                    it.state.isFinished ||
                        it.progress.getString(TranscriptionWorker.PHASE) ==
                            TranscriptionWorker.TRANSCRIBING
                }
        }
        assertEquals(WorkInfo.State.RUNNING, transcribing.state)
        val shown = awaitNotification(id) { it.flags and Notification.FLAG_FOREGROUND_SERVICE != 0 }
        assertEquals("transcription", shown.channelId)

        workManager.cancelUniqueWork(TranscriptionWorker.name(id))
        val finished = finished(id)

        assertEquals(WorkInfo.State.CANCELLED, finished.state)
        assertFalse(projects.speech(id)?.finished ?: false)

        TranscriptionWorker.start(workManager, id)
        val again = finished(id)

        assertEquals(again.outputData.toString(), WorkInfo.State.SUCCEEDED, again.state)
        assertTrue(checkNotNull(projects.speech(id)?.transcript).words.isNotEmpty())
        assertFalse(projects.transcribing(id).exists())
    }

    @Test
    fun signingOutStopsARunningTranscriptionAndRemovesItsFiles() {
        val id = project(repeats = 20)
        TranscriptionWorker.start(workManager, id)
        runBlocking {
            workManager
                .getWorkInfosForUniqueWorkFlow(TranscriptionWorker.name(id))
                .mapNotNull { it.singleOrNull() }
                .first {
                    it.state.isFinished ||
                        it.progress.getString(TranscriptionWorker.PHASE) ==
                            TranscriptionWorker.TRANSCRIBING
                }
        }

        runBlocking { app.services.removeLocalData() }

        assertEquals(
            emptyList<WorkInfo>(),
            workManager.getWorkInfosForUniqueWork(TranscriptionWorker.name(id)).get(),
        )
        assertNull(projects.speech(id))
        assertFalse(projects.transcribing(id).exists())
        assertFalse(projects.directory(id).exists())
        assertTrue(
            app.getSystemService(NotificationManager::class.java).activeNotifications.none {
                it.id == id.hashCode()
            }
        )
    }

    @Test
    fun aRunThatDiedLastTimeFailsInsteadOfStartingAgain() {
        val id = project(repeats = 1)
        projects.transcribing(id).createNewFile()
        TranscriptionWorker.start(workManager, id)

        val finished = finished(id)

        assertEquals(WorkInfo.State.FAILED, finished.state)
        assertEquals(
            TranscriptionFailure.CRASHED.name,
            finished.outputData.getString(TranscriptionWorker.FAILURE),
        )
        assertFalse(projects.transcribing(id).exists())
        assertNull(projects.speech(id))
    }

    @Test
    fun theFirstRunWithAModelSaysTheTimeLeftIsNotKnownYet() {
        val models = app.services.speechModels
        runBlocking {
            models.delete()
            models.installFromFixture()
        }
        models.refresh()
        val id = project(repeats = 20)
        TranscriptionWorker.start(workManager, id)

        assertEquals(WorkInfo.State.RUNNING, phase(id, TranscriptionWorker.TRANSCRIBING).state)

        assertEquals(
            app.getString(R.string.captions_time_unknown),
            awaitNotification(id) { it.text() != null }.text(),
        )
    }

    @Test
    fun aQueuedRunShowsItsForegroundNotificationWhileItWaits() {
        val first = project(repeats = 20)
        val second = project(repeats = 1)
        TranscriptionWorker.start(workManager, first)
        assertEquals(WorkInfo.State.RUNNING, phase(first, TranscriptionWorker.TRANSCRIBING).state)

        TranscriptionWorker.start(workManager, second)

        assertEquals(WorkInfo.State.RUNNING, phase(second, TranscriptionWorker.WAITING).state)
        assertEquals("transcription", notification(second)?.channelId)
    }

    @Test
    fun pausesAreSavedWithTheFirstWordsAndSurviveACancel() {
        val id = project(repeats = 20)
        TranscriptionWorker.start(workManager, id)
        runBlocking {
            workManager
                .getWorkInfosForUniqueWorkFlow(TranscriptionWorker.name(id))
                .mapNotNull { it.singleOrNull() }
                .first {
                    it.state.isFinished ||
                        it.progress.getDouble(TranscriptionWorker.HEARD, 0.0) > 20
                }
        }
        workManager.cancelUniqueWork(TranscriptionWorker.name(id))
        assertEquals(WorkInfo.State.CANCELLED, finished(id).state)

        val saved = checkNotNull(projects.speech(id))
        assertTrue(saved.speech.isNotEmpty())
        assertFalse(saved.finished)
    }

    @Test
    fun aModelThatFailsItsCheckFailsTheRunAndIsNoLongerReady() {
        val models = app.services.speechModels
        val file = checkNotNull(models.store.installed(models.model))
        RandomAccessFile(file, "rw").use {
            val middle = file.length() / 2
            it.seek(middle)
            val byte = it.read()
            it.seek(middle)
            it.write(byte xor 0xff)
        }
        val id = project(repeats = 1)
        TranscriptionWorker.start(workManager, id)

        val finished = finished(id)

        assertEquals(WorkInfo.State.FAILED, finished.state)
        assertEquals(
            TranscriptionFailure.MODEL.name,
            finished.outputData.getString(TranscriptionWorker.FAILURE),
        )
        assertNull(models.store.installed(models.model))
        assertNotEquals(SpeechModelStatus.Ready, runBlocking { models.status.first() })
    }

    private fun phase(id: String, phase: String): WorkInfo = runBlocking {
        workManager
            .getWorkInfosForUniqueWorkFlow(TranscriptionWorker.name(id))
            .mapNotNull { it.singleOrNull() }
            .first {
                it.state.isFinished || it.progress.getString(TranscriptionWorker.PHASE) == phase
            }
    }

    // The worker first posts a placeholder and WorkManager applies each update and the move into
    // the foreground service on its own threads, so the first notification seen can be an
    // earlier one than the state being checked.
    private fun awaitNotification(id: String, shows: (Notification) -> Boolean): Notification =
        runBlocking {
            withTimeout(10_000) {
                while (true) {
                    notification(id)?.takeIf(shows)?.let {
                        return@withTimeout it
                    }
                    delay(50)
                }
                error("unreachable")
            }
        }

    private fun Notification.text(): String? =
        extras?.getCharSequence(Notification.EXTRA_TEXT)?.toString()

    private fun notification(id: String): Notification? =
        app.getSystemService(NotificationManager::class.java)
            .activeNotifications
            .singleOrNull { it.id == id.hashCode() }
            ?.notification

    private fun finished(id: String): WorkInfo = runBlocking {
        workManager
            .getWorkInfosForUniqueWorkFlow(TranscriptionWorker.name(id))
            .mapNotNull { it.singleOrNull() }
            .first { it.state.isFinished }
    }

    private fun project(repeats: Int): String {
        val id = projects.create()
        projects.save(
            StudioProject(
                id = id,
                title = "Studio Recording",
                createdAt = 1,
                recording =
                    StudioRecording(
                        duration = 2.6 * repeats,
                        screen = StudioTrack(1080, 2340),
                        camera = null,
                        microphone = true,
                        cameraOffset = 0.0,
                    ),
            )
        )
        val clip = File(app.cacheDir, "hello.wav")
        InstrumentationRegistry.getInstrumentation().context.assets.open("speech/hello.wav").use {
            input ->
            clip.outputStream().use { input.copyTo(it) }
        }
        val samples = runBlocking { AudioDecoder.decode(clip.path) }
        clip.delete()
        writeWav(projects.screen(id), samples, repeats)
        return id
    }

    private fun writeWav(file: File, samples: FloatArray, repeats: Int) {
        val data = samples.size * 2 * repeats
        val bytes = ByteBuffer.allocate(44 + data).order(ByteOrder.LITTLE_ENDIAN)
        bytes.put("RIFF".toByteArray()).putInt(36 + data).put("WAVE".toByteArray())
        bytes.put("fmt ".toByteArray()).putInt(16).putShort(1).putShort(1)
        bytes.putInt(Pcm.SPEECH_RATE).putInt(Pcm.SPEECH_RATE * 2).putShort(2).putShort(16)
        bytes.put("data".toByteArray()).putInt(data)
        repeat(repeats) {
            for (sample in samples) bytes.putShort(
                (sample.coerceIn(-1f, 1f) * 32_767).toInt().toShort()
            )
        }
        file.writeBytes(bytes.array())
    }
}
