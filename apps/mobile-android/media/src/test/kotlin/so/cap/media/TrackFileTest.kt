package so.cap.media

import java.io.File
import java.io.IOException
import java.io.RandomAccessFile
import java.nio.ByteBuffer
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

class TrackFileTest {
    private class Sample(val time: Long, val duration: Long, val sync: Boolean, val data: ByteArray)

    @get:Rule val folder = TemporaryFolder()

    private val sps = byteArrayOf(0x67, 0x64, 0x00, 0x28, 0x11, 0x22)
    private val pps = byteArrayOf(0x68, 0x33, 0x44)
    private val video = Fmp4Track.Video(320, 568, sps, pps)
    private val audio = Fmp4Track.Audio(48_000, 1, 96_000, byteArrayOf(0x11, 0x88.toByte()))
    private val ends = ArrayList<Long>()

    private fun record(
        seconds: Int,
        sound: Boolean,
        videoLast: Boolean = false,
        keyFrameEvery: Int = 60,
    ): File {
        val file = folder.newFile()
        ends.clear()
        TrackFileSink(file).use { sink ->
            fun writer(format: Fmp4Track, track: SegmentTrack) =
                Fmp4Writer(
                    format,
                    1L * format.timescale,
                    track.ordinal + 1,
                    waitsForSync = false,
                ) { fragment ->
                    sink.write(Segment(track, fragment.index, 0.0, 0), fragment::writeTo)
                    ends += file.length()
                    fragment.recycle()
                }
            fun opened(format: Fmp4Track, track: SegmentTrack) =
                writer(format, track).also { writer ->
                    val header = writer.initialization()
                    sink.write(Segment(track, 0, 0.0, 0), { it.write(header) })
                }
            val sounds = if (sound) opened(audio, SegmentTrack.AUDIO) else null
            val pictures = opened(video, SegmentTrack.VIDEO)
            for (frame in 0 until seconds * 30) {
                pictures.append(picture(frame), frame * 3_000L, frame % keyFrameEvery == 0)
                if (sounds != null) {
                    for (packet in frame * 48 / 30 until (frame + 1) * 48 / 30) {
                        sounds.append(sound(packet), packet * 1_024L, true)
                    }
                }
            }
            if (!videoLast) pictures.finish(seconds * 90_000L)
            sounds?.finish(seconds * 48 * 1_024L)
            if (videoLast) pictures.finish(seconds * 90_000L)
        }
        return file
    }

    private fun picture(frame: Int) = ByteArray(3 + frame % 7) { (frame * 31 + it).toByte() }

    private fun sound(packet: Int) = ByteArray(2 + packet % 5) { (packet * 17 + it).toByte() }

    private fun samples(file: File, handler: String): List<Sample>? {
        val bytes = file.readBytes()
        val top = boxes(ByteBuffer.wrap(bytes))
        assertEquals(listOf("ftyp", "mdat", "moov"), top.map { it.first })
        val trak =
            Mp4Box("moov", top.last().second.let { bytes.copyOfRange(it.first, it.second) })
                .children()
                .filter { it.type == "trak" }
                .firstOrNull {
                    it.path("mdia", "hdlr").body.copyOfRange(8, 12).toString(Charsets.US_ASCII) ==
                        handler
                } ?: return null
        val table = trak.path("mdia", "minf", "stbl")
        val sizes = table.child("stsz").buffer.apply { position(8) }
        val count = sizes.int
        val durations =
            table.child("stts").buffer.run {
                position(4)
                List(int) { List(int) { getInt(position()) }.also { int } }.flatten()
            }
        val syncs =
            table
                .children()
                .firstOrNull { it.type == "stss" }
                ?.buffer
                ?.run {
                    position(4)
                    List(int) { int - 1 }.toSet()
                }
        val offsets =
            table.child("stco").buffer.run {
                position(4)
                List(int) { int }
            }
        val layout =
            table.child("stsc").buffer.run {
                position(4)
                List(int) { Triple(int, int, int) }
            }
        val samples = ArrayList<Sample>()
        var time = 0L
        for ((chunk, offset) in offsets.withIndex()) {
            var at = offset
            repeat(layout.last { it.first <= chunk + 1 }.second) {
                val index = samples.size
                val size = sizes.int
                val duration = durations[index].toLong()
                samples +=
                    Sample(
                        time,
                        duration,
                        syncs == null || index in syncs,
                        bytes.copyOfRange(at, at + size),
                    )
                time += duration
                at += size
            }
        }
        assertEquals(count, samples.size)
        return samples
    }

    private fun boxes(buffer: ByteBuffer): List<Pair<String, Pair<Int, Int>>> {
        val found = ArrayList<Pair<String, Pair<Int, Int>>>()
        var at = 0
        while (at < buffer.limit()) {
            val short = buffer.getInt(at)
            val header = if (short == 1) 16 else 8
            val size = if (short == 1) buffer.getLong(at + 8).toInt() else short
            val type = ByteArray(4) { buffer.get(at + 4 + it) }.toString(Charsets.US_ASCII)
            found += type to (at + header to at + size)
            at += size
        }
        return found
    }

    @Test
    fun aFinishedFileHoldsEverySampleInOrder() {
        val file = record(seconds = 7, sound = true)
        val finished = TrackFile.finish(file)
        assertEquals(7.0, finished.videoSeconds, 1e-9)
        assertEquals(7 * 48 * 1_024 / 48_000.0, checkNotNull(finished.audioSeconds), 1e-9)
        val pictures = checkNotNull(samples(file, "vide"))
        assertEquals(210, pictures.size)
        for ((frame, sample) in pictures.withIndex()) {
            assertEquals(frame * 3_000L, sample.time)
            assertEquals(3_000L, sample.duration)
            assertEquals(frame % 60 == 0, sample.sync)
            assertArrayEquals(picture(frame), sample.data)
        }
        val sounds = checkNotNull(samples(file, "soun"))
        assertEquals(7 * 48, sounds.size)
        for ((packet, sample) in sounds.withIndex()) {
            assertEquals(packet * 1_024L, sample.time)
            assertTrue(sample.sync)
            assertArrayEquals(sound(packet), sample.data)
        }
    }

    // Both tracks of an Instant recording are written as track 1, each in files of its own.
    @Test
    fun theUploadedPiecesJoinIntoOneFileWithSoundAndPictureApart() {
        fun pieces(format: Fmp4Track, name: String, write: (Fmp4Writer) -> Unit): List<File> {
            val files = ArrayList<File>()
            val writer =
                Fmp4Writer(format, 2L * format.timescale) { fragment ->
                    files += folder.newFile("$name-${fragment.index}")
                    files.last().outputStream().use(fragment::writeTo)
                    fragment.recycle()
                }
            files += folder.newFile("$name-init")
            files.last().writeBytes(writer.initialization())
            write(writer)
            return files
        }
        val pictures =
            pieces(video, "video") { writer ->
                repeat(5 * 30) { writer.append(picture(it), it * 3_000L, it % 60 == 0) }
                writer.finish(5 * 90_000L)
            }
        val sounds =
            pieces(audio, "audio") { writer ->
                repeat(5 * 48 - 60) { writer.append(sound(it), it * 1_024L, true) }
                writer.finish((5 * 48 - 60) * 1_024L)
            }
        assertTrue("one track has more pieces than the other", pictures.size > sounds.size)
        val file = folder.newFile("joined.mp4")
        val finished =
            RandomAccessFile(file, "rw").use {
                TrackFile.join(listOf(pictures, sounds), it.channel, it.channel)
            }
        assertEquals(5.0, finished.videoSeconds, 1e-9)
        assertEquals(180 * 1_024 / 48_000.0, checkNotNull(finished.audioSeconds), 1e-9)
        val shown = checkNotNull(samples(file, "vide"))
        assertEquals(150, shown.size)
        shown.forEachIndexed { frame, sample -> assertArrayEquals(picture(frame), sample.data) }
        val heard = checkNotNull(samples(file, "soun"))
        assertEquals(180, heard.size)
        heard.forEachIndexed { packet, sample -> assertArrayEquals(sound(packet), sample.data) }
    }

    @Test
    fun aRecordingWithoutSoundHasOneTrack() {
        val file = record(seconds = 3, sound = false)
        assertNull(TrackFile.finish(file).audioSeconds)
        assertEquals(90, checkNotNull(samples(file, "vide")).size)
        assertNull(samples(file, "soun"))
    }

    @Test
    fun aFileCutOffAnywhereKeepsEveryWholeFragment() {
        val whole = record(seconds = 7, sound = true).readBytes()
        val written = ends.toList()
        for (cut in listOf(written[3] - 1, written[3], written[3] + 5, whole.size - 1L)) {
            val file = folder.newFile()
            file.writeBytes(whole.copyOf(cut.toInt()))
            val expected = written.last { it <= cut }
            val seconds = TrackFile.finish(file).videoSeconds
            RandomAccessFile(file, "r").use {
                it.seek(40)
                assertEquals(expected, it.readLong() + 32)
            }
            val kept = checkNotNull(samples(file, "vide"))
            assertEquals(kept.size / 30.0, seconds, 1e-9)
            kept.forEachIndexed { frame, sample -> assertArrayEquals(picture(frame), sample.data) }
        }
    }

    @Test
    fun aKeyFrameThatIsLongInComingDoesNotKeepPicturesOffTheDisk() {
        val whole = record(seconds = 12, sound = false, keyFrameEvery = 330).readBytes()
        val file = folder.newFile()
        file.writeBytes(whole.copyOf(ends[7].toInt() + 9))
        assertEquals(8.0, TrackFile.finish(file).videoSeconds, 1e-9)
        val kept = checkNotNull(samples(file, "vide"))
        assertEquals(listOf(0), kept.indices.filter { kept[it].sync })
        kept.forEachIndexed { frame, sample -> assertArrayEquals(picture(frame), sample.data) }
    }

    @Test
    fun finishingTwiceChangesNothing() {
        val file = record(seconds = 4, sound = true)
        val first = TrackFile.finish(file)
        val bytes = file.readBytes()
        assertTrue(TrackFile.hasVideo(file))
        assertEquals(first.videoSeconds, TrackFile.finish(file).videoSeconds, 0.0)
        assertArrayEquals(bytes, file.readBytes())
    }

    @Test
    fun aFinishInterruptedBeforeTheHeaderWasClosedCanRunAgain() {
        val file = record(seconds = 4, sound = true)
        TrackFile.finish(file)
        val bytes = file.readBytes()
        RandomAccessFile(file, "rw").use {
            it.seek(40)
            it.writeLong(0)
        }
        assertEquals(4.0, TrackFile.finish(file).videoSeconds, 1e-9)
        assertArrayEquals(bytes, file.readBytes())
    }

    @Test
    fun aFileWithoutAWholePictureFragmentHasNoVideo() {
        val whole = record(seconds = 3, sound = false).readBytes()
        val file = folder.newFile()
        assertFalse(TrackFile.hasVideo(File(folder.root, "missing.mp4")))
        file.writeBytes(whole.copyOf(ends.first().toInt() - 1))
        assertFalse(TrackFile.hasVideo(file))
        assertThrows(IOException::class.java) { TrackFile.finish(file) }
    }
}
