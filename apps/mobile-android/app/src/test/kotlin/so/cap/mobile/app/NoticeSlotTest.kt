package so.cap.mobile.app

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class NoticeSlotTest {
    private val slot = NoticeSlot()

    @Test
    fun theFirstUploadTakesOverTheRecordingNotice() {
        assertTrue(slot.claim("first", capturing = false))
        assertTrue(slot.claim("first", capturing = false))
        assertFalse(slot.claim("second", capturing = false))
    }

    @Test
    fun aNewRecordingTakesTheNoticeBack() {
        slot.claim("first", capturing = false)
        assertFalse(slot.claim("first", capturing = true))
        assertTrue(slot.claim("second", capturing = false))
        assertFalse(slot.release("first"))
    }

    @Test
    fun aFinishedUploadLeavesTheNoticeToTheNextOne() {
        slot.claim("first", capturing = false)
        assertTrue(slot.release("first"))
        assertTrue(slot.claim("second", capturing = false))
    }

    @Test
    fun artKeepsItsShapeWithinTheNoticeLimit() {
        assertEquals(576 to 1280, NoticeArt.fitted(1080, 2400))
        assertEquals(320 to 180, NoticeArt.fitted(320, 180))
    }
}
