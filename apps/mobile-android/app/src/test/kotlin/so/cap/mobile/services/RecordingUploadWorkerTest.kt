package so.cap.mobile.services

import androidx.work.ListenableWorker
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class RecordingUploadWorkerTest {
    @Test
    fun aWorkerThatMayNotStartInTheForegroundStillUploads() = runBlocking {
        var transferred = false

        val result =
            RecordingUploadWorker.upload(
                promote = {
                    throw IllegalStateException("startForegroundService() not allowed")
                },
                transfer = { transferred = true },
            )

        assertTrue(transferred)
        assertEquals(ListenableWorker.Result.success(), result)
    }

    @Test
    fun aWorkerInTheForegroundUploads() = runBlocking {
        val steps = mutableListOf<String>()

        val result =
            RecordingUploadWorker.upload(
                promote = { steps += "promote" },
                transfer = { steps += "transfer" },
            )

        assertEquals(listOf("promote", "transfer"), steps)
        assertEquals(ListenableWorker.Result.success(), result)
    }
}
