package so.cap.mobile.app

import androidx.work.Data
import androidx.work.WorkInfo
import androidx.work.workDataOf
import java.util.UUID
import kotlin.time.Duration.Companion.seconds
import kotlin.time.TestTimeSource
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test
import so.cap.kit.PendingUpload
import so.cap.mobile.features.home.loomImportUrl
import so.cap.mobile.services.ProgressThrottle
import so.cap.mobile.services.UploadWorker

class UploadTest {
    @Test
    fun namesUploadsAfterTheFileOrTheFallback() {
        assertEquals("Holiday.mp4", uploadFileName(" Holiday ", "mp4", fallback = "Video"))
        assertEquals("Video.mov", uploadFileName("  ", "mov", fallback = "Video"))
        assertEquals("Photo.jpg", uploadFileName(null, "jpg", fallback = "Photo"))
        assertEquals("a".repeat(120) + ".jpg", uploadFileName("a".repeat(200), "jpg", "Photo"))
    }

    @Test
    fun serverProgressIsReportedAtMostEveryFiveSecondsAndAlwaysAtTheEnd() {
        val clock = TestTimeSource()
        val throttle = ProgressThrottle(5.seconds, clock)

        assertTrue(throttle.shouldReport(finished = false))
        clock += 4.seconds
        assertFalse(throttle.shouldReport(finished = false))
        assertTrue(throttle.shouldReport(finished = true))
        clock += 4.seconds
        assertFalse(throttle.shouldReport(finished = false))
        clock += 1.seconds
        assertTrue(throttle.shouldReport(finished = false))
    }

    @Test
    fun anUploadLeftWithoutItsWorkIsFinishedOrFailedOnRelaunch() {
        val sending =
            PendingUpload(
                capId = "cap_a",
                shareUrl = "https://cap.so/s/cap_a",
                rawFileKey = "u/cap_a/raw-upload.mp4",
                contentLength = 5,
                title = "Clip",
                userId = "user_1",
                isImage = false,
                sourceFile = "clip.mov",
                temporaryBody = null,
            )
        val sent = sending.copy(state = PendingUpload.State.UPLOADED)

        assertEquals(RestoredUpload.Follow, restoredUpload(sending, hasWork = true))
        assertEquals(RestoredUpload.Follow, restoredUpload(sent, hasWork = true))
        assertEquals(RestoredUpload.Fail, restoredUpload(sending, hasWork = false))
        assertEquals(RestoredUpload.Finish, restoredUpload(sent, hasWork = false))
    }

    @Test
    fun thePreparationNotificationStaysUntilTheWorkerShowsItsOwn() {
        fun info(state: WorkInfo.State, progress: Data = Data.EMPTY) =
            WorkInfo(UUID.randomUUID(), state, emptySet(), progress = progress)
        val reported = workDataOf(UploadWorker.FRACTION to 0.0)

        assertFalse(workerHasTakenOver(info(WorkInfo.State.ENQUEUED)))
        assertFalse(workerHasTakenOver(info(WorkInfo.State.BLOCKED)))
        assertFalse(workerHasTakenOver(info(WorkInfo.State.RUNNING)))
        assertTrue(workerHasTakenOver(info(WorkInfo.State.RUNNING, reported)))
        assertTrue(workerHasTakenOver(info(WorkInfo.State.SUCCEEDED)))
        assertTrue(workerHasTakenOver(info(WorkInfo.State.FAILED)))
        assertTrue(workerHasTakenOver(info(WorkInfo.State.CANCELLED)))
    }

    @Test
    fun thePreparationNotificationIsFoundByItsCapAfterARestart() {
        assertEquals(preparingTag("cap_a"), preparingTag("cap_a"))
        assertNotEquals("cap_a", preparingTag("cap_a"))
        assertNotEquals(preparingTag("cap_a"), preparingTag("cap_b"))
    }

    @Test
    fun aPickedFileThatCannotBeReadIsRefusedAsUnreadable() {
        for (error in listOf(SecurityException("revoked"), IllegalArgumentException("gone"))) {
            val refused =
                assertThrows(UploadPreparationException::class.java) {
                    readPicked<Unit> { throw error }
                }
            assertEquals(UploadPreparationException.UNREADABLE, refused.message)
        }
        assertEquals("Clip", readPicked { "Clip" })
    }

    @Test
    fun loomImportsTakeOnlyHttpsLoomLinks() {
        assertEquals(
            "https://www.loom.com/share/abc",
            loomImportUrl("  https://www.loom.com/share/abc "),
        )
        assertEquals("https://loom.com/share/abc", loomImportUrl("https://LOOM.com/share/abc"))
        assertNull(loomImportUrl("http://www.loom.com/share/abc"))
        assertNull(loomImportUrl("https://loom.com.evil.example/share/abc"))
        assertNull(loomImportUrl("https://notloom.com/share/abc"))
        assertNull(loomImportUrl("www.loom.com/share/abc"))
        assertNull(loomImportUrl(""))
    }
}
