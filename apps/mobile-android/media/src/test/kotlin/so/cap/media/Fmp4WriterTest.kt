package so.cap.media

import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class Fmp4WriterTest {
    private class Emitted(val index: Int, val duration: Long, val data: ByteArray)

    private val sps = byteArrayOf(0x67, 0x64, 0x00, 0x28, 0x11, 0x22)
    private val pps = byteArrayOf(0x68, 0x33, 0x44)
    private val video = Fmp4Track.Video(1080, 1920, sps, pps)
    private val audio = Fmp4Track.Audio(48_000, 1, 96_000, byteArrayOf(0x11, 0x88.toByte()))
    private val emitted = ArrayList<Emitted>()

    private fun writer(track: Fmp4Track) =
        Fmp4Writer(track, 2L * track.timescale) { fragment ->
            emitted += Emitted(fragment.index, fragment.duration, fragment.toByteArray())
            fragment.recycle()
        }

    private fun frame(index: Int) = byteArrayOf(index.toByte(), (index shr 8).toByte(), 7)

    @Test
    fun initializationDescribesOneFragmentedVideoTrack() {
        val top = Mp4Box.parse(writer(video).initialization())
        assertEquals(listOf("ftyp", "moov"), top.map { it.type })
        assertEquals("iso5", top[0].body.copyOfRange(0, 4).toString(Charsets.US_ASCII))
        val moov = top[1]
        assertEquals(listOf("mvhd", "trak", "mvex"), moov.children().map { it.type })
        val trak = moov.child("trak")
        assertEquals(listOf("tkhd", "mdia"), trak.children().map { it.type })
        assertEquals(1, trak.child("tkhd").buffer.getInt(12))
        assertEquals(1080 shl 16, trak.child("tkhd").buffer.getInt(76))
        assertEquals(1920 shl 16, trak.child("tkhd").buffer.getInt(80))
        assertEquals(90_000, trak.path("mdia", "mdhd").buffer.getInt(12))
        assertEquals(
            "vide",
            trak.path("mdia", "hdlr").body.copyOfRange(8, 12).toString(Charsets.US_ASCII),
        )
        val table = trak.path("mdia", "minf", "stbl")
        assertEquals(
            listOf("stsd", "stts", "stsc", "stsz", "stco"),
            table.children().map { it.type },
        )
        assertEquals(8, table.child("stts").body.size)
        val entry = table.child("stsd").child("avc1", skip = 8)
        assertEquals(1080, entry.buffer.getShort(24).toInt())
        assertEquals(1920, entry.buffer.getShort(26).toInt())
        assertArrayEquals(
            byteArrayOf(1, 0x64, 0x00, 0x28, 0xFF.toByte(), 0xE1.toByte(), 0, 6) +
                sps +
                byteArrayOf(1, 0, 3) +
                pps +
                byteArrayOf(0xFD.toByte(), 0xF8.toByte(), 0xF8.toByte(), 0),
            entry.child("avcC", skip = 78).body,
        )
        val defaults = moov.path("mvex", "trex")
        assertEquals(24, defaults.body.size)
        assertEquals(1, defaults.buffer.getInt(4))
        assertEquals(1, defaults.buffer.getInt(8))
    }

    @Test
    fun parameterSetExtensionIsOnlyWrittenForHighProfile() {
        val main = byteArrayOf(0x67, 0x4D, 0x00, 0x28, 0x11)
        val entry =
            Mp4Box.parse(writer(Fmp4Track.Video(720, 1280, main, pps)).initialization())[1].path(
                    "trak",
                    "mdia",
                    "minf",
                    "stbl",
                    "stsd",
                )
                .child("avc1", skip = 8)
        assertArrayEquals(
            byteArrayOf(1, 0x4D, 0x00, 0x28, 0xFF.toByte(), 0xE1.toByte(), 0, 5) +
                main +
                byteArrayOf(1, 0, 3) +
                pps,
            entry.child("avcC", skip = 78).body,
        )
    }

    @Test
    fun initializationCarriesTheAudioConfiguration() {
        val trak = Mp4Box.parse(writer(audio).initialization())[1].child("trak")
        assertEquals(0, trak.child("tkhd").buffer.getInt(76))
        assertEquals(0x0100, trak.child("tkhd").buffer.getShort(36).toInt())
        assertEquals(48_000, trak.path("mdia", "mdhd").buffer.getInt(12))
        assertEquals(
            "soun",
            trak.path("mdia", "hdlr").body.copyOfRange(8, 12).toString(Charsets.US_ASCII),
        )
        assertEquals(
            listOf("smhd", "dinf", "stbl"),
            trak.path("mdia", "minf").children().map { it.type },
        )
        val entry = trak.path("mdia", "minf", "stbl", "stsd").child("mp4a", skip = 8)
        assertEquals(1, entry.buffer.getShort(16).toInt())
        assertEquals(48_000, entry.buffer.getInt(24) ushr 16)
        assertArrayEquals(
            byteArrayOf(
                0,
                0,
                0,
                0,
                3,
                25,
                0,
                0,
                0,
                4,
                17,
                0x40,
                0x15,
                0,
                0,
                0,
                0,
                1,
                0x77,
                0,
                0,
                1,
                0x77,
                0,
                5,
                2,
                0x11,
                0x88.toByte(),
                6,
                1,
                2,
            ),
            entry.child("esds", skip = 28).body,
        )
    }

    @Test
    fun cutsOnTheFirstKeyFrameAtOrAfterEachMark() {
        val writer = writer(video)
        for (index in 0 until 300) writer.append(frame(index), index * 3000L, index % 60 == 0)
        assertEquals(listOf(1, 2, 3, 4), emitted.map { it.index })
        writer.finish(900_000)
        assertEquals(listOf(1, 2, 3, 4, 5), emitted.map { it.index })
        assertEquals(List(5) { 180_000L }, emitted.map { it.duration })
        for ((position, segment) in emitted.withIndex()) {
            val fragment = Fragment(segment.data)
            assertEquals(listOf("moof", "mdat"), fragment.boxes)
            assertEquals(position + 1, fragment.sequence)
            assertEquals(position * 180_000L, fragment.baseTime)
            assertEquals(60, fragment.samples.size)
            assertEquals(listOf(true) + List(59) { false }, fragment.samples.map { it.sync })
            assertEquals(180_000L, fragment.samples.sumOf { it.duration })
        }
    }

    @Test
    fun aKeyFrameBeforeTheMarkDoesNotCut() {
        val writer = writer(video)
        val keys = setOf(0, 59, 70, 119, 121)
        for (index in 0 until 130) writer.append(frame(index), index * 3000L, index in keys)
        assertEquals(listOf(210_000L, 153_000L), emitted.map { it.duration })
        assertEquals(540_000L, writer.nextMark)
        val first = Fragment(emitted[0].data)
        assertEquals(0x601, first.layout)
        assertEquals((0 until 70).map { it == 0 || it == 59 }, first.samples.map { it.sync })
    }

    @Test
    fun marksStayOnTheIntervalAfterALateKeyFrame() {
        val writer = writer(video)
        for (index in 0 until 200) {
            writer.append(frame(index), index * 3000L, index == 0 || index == 65 || index == 120)
        }
        assertEquals(listOf(195_000L, 165_000L), emitted.map { it.duration })
        assertEquals(360_000L, Fragment(emitted[1].data).baseTime + emitted[1].duration)
    }

    @Test
    fun aFragmentPointsAtItsOwnSamples() {
        val writer = writer(video)
        val times = listOf(0L, 3000, 6100, 9000, 180_000)
        times.forEachIndexed { index, time ->
            writer.append(frame(index), time, index == 0 || index == 4)
        }
        val fragment = Fragment(emitted.single().data)
        assertEquals(0x305, fragment.layout)
        assertEquals(fragment.moofSize + 8, fragment.dataOffset)
        assertEquals(listOf(3000L, 3100L, 2900L, 171_000L), fragment.samples.map { it.duration })
        assertEquals(List(4) { 3 }, fragment.samples.map { it.size })
        assertArrayEquals(
            (0 until 4).flatMap { frame(it).asList() }.toByteArray(),
            fragment.payload,
        )
    }

    @Test
    fun finishHoldsTheLastSampleToTheEnd() {
        val writer = writer(video)
        for (index in 0 until 30) writer.append(frame(index), index * 3000L, index == 0)
        assertTrue(emitted.isEmpty())
        writer.finish(135_000)
        assertEquals(135_000L, emitted.single().duration)
        val samples = Fragment(emitted.single().data).samples
        assertEquals(48_000L, samples.last().duration)
        assertEquals(135_000L, samples.sumOf { it.duration })
    }

    @Test
    fun finishWithoutSamplesWritesNothing() {
        writer(video).finish(90_000)
        assertTrue(emitted.isEmpty())
    }

    @Test
    fun audioCutsOnPacketBoundaries() {
        val writer = writer(audio)
        for (index in 0 until 400) writer.append(frame(index), index * 1024L, true)
        writer.finish(400 * 1024L)
        assertEquals(listOf(94, 94, 94, 93, 25), emitted.map { Fragment(it.data).samples.size })
        assertEquals(
            listOf(96_256L, 96_256L, 96_256L, 95_232L, 25_600L),
            emitted.map { it.duration },
        )
        val fragment = Fragment(emitted[1].data)
        assertEquals(0x201, fragment.layout)
        assertEquals(96_256L, fragment.baseTime)
        assertFalse(fragment.samples.any { !it.sync || it.duration != 1024L })
    }
}
