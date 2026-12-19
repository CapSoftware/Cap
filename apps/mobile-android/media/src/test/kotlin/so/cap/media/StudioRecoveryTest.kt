package so.cap.media

import java.io.File
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

class StudioRecoveryTest {
    @get:Rule val folder = TemporaryFolder()

    @Test
    fun aTruncatedFragmentDoesNotBecomePartOfTheRecoveredTrack() {
        val directory = folder.newFolder()
        val joined = folder.newFile()
        val track =
            Fmp4Track.Video(
                320,
                568,
                byteArrayOf(0x67, 0x64, 0x00, 0x28, 0x11, 0x22),
                byteArrayOf(0x68, 0x33, 0x44),
            )
        val fragments = mutableListOf<ByteArray>()
        val writer = Fmp4Writer(track, 90_000L) { _, _, bytes -> fragments += bytes }
        val init = writer.initialization()
        File(directory, "video_init.mp4").writeBytes(init)
        writer.append(byteArrayOf(1, 2), 0L, true)
        writer.append(byteArrayOf(3, 4), 90_000L, true)
        writer.finish(180_000L)

        val first = File(directory, "video_000001.m4s")
        first.writeBytes(fragments.first().copyOf(3))
        assertFalse(TrackFiles.hasVideoPrefix(directory))
        assertFalse(TrackFiles.join(directory, SegmentTrack.VIDEO, joined, recovering = true))

        first.writeBytes(fragments.first())
        val second = File(directory, "video_000002.m4s")
        val tail = fragments.last().copyOf(fragments.last().size - 1)
        second.writeBytes(tail)
        assertTrue(TrackFiles.hasVideoPrefix(directory))
        assertTrue(TrackFiles.join(directory, SegmentTrack.VIDEO, joined, recovering = true))
        assertArrayEquals(init + fragments.first(), joined.readBytes())
        assertArrayEquals(tail, second.readBytes())
    }
}
