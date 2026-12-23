package so.cap.mobile.features.studio

import androidx.work.Data
import androidx.work.WorkInfo
import androidx.work.workDataOf
import java.util.UUID
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.test.StandardTestDispatcher
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import so.cap.kit.CutKind
import so.cap.kit.EditRange
import so.cap.kit.EditTimeline
import so.cap.kit.SpeechAnalysis
import so.cap.kit.SpokenWord
import so.cap.kit.Transcript
import so.cap.mobile.R
import so.cap.mobile.app.StudioProjects
import so.cap.mobile.services.TranscriptionFailure
import so.cap.mobile.services.TranscriptionWorker

@OptIn(ExperimentalCoroutinesApi::class)
class StudioSpeechTest {
    @get:Rule val folder = TemporaryFolder()

    private val infos = MutableSharedFlow<List<WorkInfo>>()

    private fun work(
        state: WorkInfo.State,
        id: UUID = UUID.randomUUID(),
        progress: Data = workDataOf(),
        output: Data = workDataOf(),
    ) = WorkInfo(id, state, emptySet(), output, progress)

    private suspend fun TestScope.show(vararg work: WorkInfo) {
        infos.emit(work.toList())
        runCurrent()
    }

    private fun TestScope.follow(): Triple<StudioSpeech, StudioProjects, String> {
        val projects = StudioProjects(folder.newFolder("studio"), folder.newFolder("exports"))
        val id = projects.create()
        val dispatcher = StandardTestDispatcher(testScheduler)
        val speech = StudioSpeech(id, projects, infos, {}, {}, dispatcher)
        backgroundScope.launch(dispatcher) { speech.follow() }
        runCurrent()
        return Triple(speech, projects, id)
    }

    @Test
    fun eachWorkStateShowsItsStep() = runTest {
        val (speech) = follow()
        assertEquals(StudioSpeech.State.Idle, speech.state)

        show(work(WorkInfo.State.ENQUEUED))
        assertEquals(StudioSpeech.State.Listening, speech.state)

        show(
            work(
                WorkInfo.State.RUNNING,
                progress = workDataOf(TranscriptionWorker.PHASE to TranscriptionWorker.WAITING),
            )
        )
        assertEquals(StudioSpeech.State.Listening, speech.state)

        show(
            work(
                WorkInfo.State.RUNNING,
                progress =
                    workDataOf(
                        TranscriptionWorker.PHASE to TranscriptionWorker.TRANSCRIBING,
                        TranscriptionWorker.PERCENT to 40,
                        TranscriptionWorker.REMAINING to TranscriptionWorker.UNKNOWN,
                    ),
            )
        )
        assertEquals(StudioSpeech.State.Transcribing(40, null), speech.state)

        show(
            work(
                WorkInfo.State.RUNNING,
                progress =
                    workDataOf(
                        TranscriptionWorker.PHASE to TranscriptionWorker.TRANSCRIBING,
                        TranscriptionWorker.PERCENT to 60,
                        TranscriptionWorker.REMAINING to 90L,
                    ),
            )
        )
        assertEquals(StudioSpeech.State.Transcribing(60, 90), speech.state)

        show(work(WorkInfo.State.CANCELLED))
        assertEquals(StudioSpeech.State.Idle, speech.state)
    }

    @Test
    fun aFailedRunExplainsWhy() = runTest {
        val (speech) = follow()
        val messages =
            mapOf(
                TranscriptionFailure.CRASHED to R.string.captions_failed_last_time,
                TranscriptionFailure.NO_AUDIO to R.string.captions_no_audio,
                TranscriptionFailure.UNSUPPORTED to R.string.captions_unsupported,
                TranscriptionFailure.MODEL to R.string.captions_model_damaged,
                TranscriptionFailure.FAILED to R.string.captions_failed,
            )
        for ((failure, message) in messages) {
            show(
                work(
                    WorkInfo.State.FAILED,
                    output = workDataOf(TranscriptionWorker.FAILURE to failure.name),
                )
            )
            assertEquals(StudioSpeech.State.Failed(message), speech.state)
        }
    }

    @Test
    fun theAnalysisIsReloadedOnceForEachRunThatSucceeds() = runTest {
        val (speech, projects, id) = follow()
        assertNull(speech.analysis)
        val first = SpeechAnalysis(listOf(EditRange(1.0, 2.5)))
        val second = SpeechAnalysis(listOf(EditRange(4.0, 6.0)))
        projects.saveSpeech(id, first)
        val run = UUID.randomUUID()

        show(work(WorkInfo.State.SUCCEEDED, id = run))
        assertEquals(first, speech.analysis)
        assertEquals(StudioSpeech.State.Idle, speech.state)

        projects.saveSpeech(id, second)
        show(work(WorkInfo.State.SUCCEEDED, id = run))
        assertEquals(first, speech.analysis)

        show(work(WorkInfo.State.SUCCEEDED, id = UUID.randomUUID()))
        assertEquals(second, speech.analysis)
    }

    @Test
    fun wordsShowWhileTheRestIsStillBeingRead() = runTest {
        val (speech, projects, id) = follow()
        val run = UUID.randomUUID()
        suspend fun heard(seconds: Double, vararg words: SpokenWord) {
            val transcript =
                Transcript("whisper.cpp", "base.en-q8_0", "en", words.toList(), aligned = true)
            projects.saveSpeech(id, SpeechAnalysis(emptyList(), transcript, heardUntil = seconds))
            show(
                work(
                    WorkInfo.State.RUNNING,
                    run,
                    progress =
                        workDataOf(
                            TranscriptionWorker.PHASE to TranscriptionWorker.TRANSCRIBING,
                            TranscriptionWorker.HEARD to seconds,
                        ),
                )
            )
        }

        heard(8.0, SpokenWord("Hello", 0.5, 1.0, 0.9))
        assertEquals("Hello", speech.analysis?.transcript?.text)

        heard(20.0, SpokenWord("Hello", 0.5, 1.0, 0.9), SpokenWord("there", 9.0, 9.4, 0.9))
        assertEquals("Hello there", speech.analysis?.transcript?.text)
        assertEquals(true, speech.working)
    }

    @Test
    fun pausesSavedByARunThatFailedOrWasCancelledShowAtOnce() = runTest {
        val (speech, projects, id) = follow()
        val pauses = SpeechAnalysis(listOf(EditRange(1.0, 2.5)))
        val more = SpeechAnalysis(listOf(EditRange(4.0, 6.0)))

        projects.saveSpeech(id, pauses)
        show(work(WorkInfo.State.FAILED))
        assertEquals(pauses, speech.analysis)

        projects.saveSpeech(id, more)
        show(work(WorkInfo.State.CANCELLED))
        assertEquals(more, speech.analysis)
        assertEquals(StudioSpeech.State.Idle, speech.state)
    }

    @Test
    fun cleanUpOffersFillersSwitchedOffAndPausesSwitchedOn() {
        val transcript =
            Transcript(
                "whisper.cpp",
                "base.en-q5_1",
                "en",
                listOf(
                    SpokenWord("So", 0.5, 0.8, 0.9),
                    SpokenWord("um", 1.0, 1.4, 0.6),
                    SpokenWord("this", 1.6, 1.9, 0.9),
                ),
            )

        val cuts =
            cleanupCuts(SpeechAnalysis(listOf(EditRange(4.0, 7.0)), transcript), EditTimeline(10.0))

        assertEquals(
            setOf(CutKind.SILENCE to true, CutKind.FILLER to false),
            cuts.map { it.kind to it.remove }.toSet(),
        )
        assertEquals(2, cuts.size)
    }

    @Test
    fun anUnfinishedRunWinsOverAnOlderFinishedOne() = runTest {
        val (speech) = follow()

        show(work(WorkInfo.State.FAILED), work(WorkInfo.State.ENQUEUED))

        assertEquals(StudioSpeech.State.Listening, speech.state)
    }
}
