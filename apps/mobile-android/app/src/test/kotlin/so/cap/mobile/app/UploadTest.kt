package so.cap.mobile.app

import kotlin.time.Duration.Companion.seconds
import kotlin.time.TestTimeSource
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test
import so.cap.mobile.features.home.loomImportUrl
import so.cap.mobile.services.ProgressThrottle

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
    fun preparationAndUploadShareOneNoticePerCap() {
        assertEquals(Notifications.uploadId("cap_a"), Notifications.uploadId("cap_a"))
        assertNotEquals(Notifications.uploadId("cap_a"), Notifications.uploadId("cap_b"))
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
