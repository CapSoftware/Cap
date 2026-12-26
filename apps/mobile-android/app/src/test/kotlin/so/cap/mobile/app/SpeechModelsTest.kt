package so.cap.mobile.app

import androidx.work.Data
import androidx.work.WorkInfo
import androidx.work.workDataOf
import java.util.UUID
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import so.cap.kit.ModelFailure
import so.cap.mobile.services.SpeechModelWorker

class SpeechModelsTest {
    private fun work(
        state: WorkInfo.State,
        progress: Data = workDataOf(),
        output: Data = workDataOf(),
    ) = WorkInfo(UUID.randomUUID(), state, emptySet(), output, progress)

    private fun status(vararg infos: WorkInfo, ready: Boolean = false, supported: Boolean = true) =
        SpeechModels.status(infos.toList(), ready, supported, BYTES)

    @Test
    fun anInstalledModelIsReadyWhateverTheDownloadWorkSays() {
        assertEquals(SpeechModelStatus.Ready, status(ready = true))
        assertEquals(
            SpeechModelStatus.Ready,
            status(work(WorkInfo.State.FAILED), ready = true),
        )
    }

    @Test
    fun aPhoneThatCannotRunTheModelIsNeverOfferedIt() {
        assertEquals(SpeechModelStatus.Unsupported, status(supported = false))
        assertEquals(SpeechModelStatus.Unsupported, status(ready = true, supported = false))
    }

    @Test
    fun theDownloadWorkSetsTheStatusUntilTheModelIsInstalled() {
        assertEquals(SpeechModelStatus.Absent, status())
        assertEquals(SpeechModelStatus.Waiting, status(work(WorkInfo.State.ENQUEUED)))
        assertEquals(SpeechModelStatus.Waiting, status(work(WorkInfo.State.BLOCKED)))
        assertEquals(
            SpeechModelStatus.Downloading(0, BYTES),
            status(work(WorkInfo.State.RUNNING)),
        )
        assertEquals(
            SpeechModelStatus.Downloading(25, 100),
            status(
                work(
                    WorkInfo.State.RUNNING,
                    progress =
                        workDataOf(
                            SpeechModelWorker.RECEIVED to 25L,
                            SpeechModelWorker.TOTAL to 100L,
                        ),
                )
            ),
        )
        assertEquals(
            SpeechModelStatus.Failed(ModelFailure.HASH),
            status(
                work(
                    WorkInfo.State.FAILED,
                    output = workDataOf(SpeechModelWorker.FAILURE to ModelFailure.HASH.name),
                )
            ),
        )
        assertEquals(SpeechModelStatus.Absent, status(work(WorkInfo.State.CANCELLED)))
    }

    @Test
    fun anUnfinishedDownloadWinsOverAnOlderFinishedOne() {
        assertEquals(
            SpeechModelStatus.Waiting,
            status(work(WorkInfo.State.FAILED), work(WorkInfo.State.ENQUEUED)),
        )
    }

    @Test
    fun theMobileDataChoiceRestartsTheDownloadOnlyWhileItIsUnfinished() {
        assertFalse(SpeechModels.restartsDownload(emptyList()))
        assertFalse(SpeechModels.restartsDownload(listOf(work(WorkInfo.State.SUCCEEDED))))
        assertFalse(SpeechModels.restartsDownload(listOf(work(WorkInfo.State.FAILED))))
        assertFalse(SpeechModels.restartsDownload(listOf(work(WorkInfo.State.CANCELLED))))
        assertTrue(SpeechModels.restartsDownload(listOf(work(WorkInfo.State.ENQUEUED))))
        assertTrue(SpeechModels.restartsDownload(listOf(work(WorkInfo.State.RUNNING))))
    }

    private companion object {
        const val BYTES = 59_721_011L
    }
}
