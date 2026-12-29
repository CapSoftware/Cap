package so.cap.media

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class SegmentTest {
    @Test
    fun fileNamesMatchTheIosRecorder() {
        assertEquals("video_init.mp4", Segment(SegmentTrack.VIDEO, 0, 0.0, 1).fileName)
        assertEquals("audio_init.mp4", Segment(SegmentTrack.AUDIO, 0, 0.0, 1).fileName)
        assertEquals("video_000007.m4s", Segment(SegmentTrack.VIDEO, 7, 2.0, 1).fileName)
        assertEquals("audio_123456.m4s", Segment(SegmentTrack.AUDIO, 123_456, 2.0, 1).fileName)
        assertTrue(Segment(SegmentTrack.VIDEO, 0, 0.0, 1).isInitialization)
        assertFalse(Segment(SegmentTrack.VIDEO, 1, 2.0, 1).isInitialization)
    }

    @Test
    fun failuresCarryTheIosWording() {
        assertEquals(
            "The camera's video couldn't be encoded.",
            SegmentWriterException(SegmentWriterException.Reason.CANT_ENCODE).message,
        )
        assertEquals(
            "Cap couldn't save the recording. Free up some space and try again.",
            SegmentWriterException(SegmentWriterException.Reason.WRITE_FAILED).message,
        )
    }
}
