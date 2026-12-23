package so.cap.media

import java.io.File
import java.io.IOException
import java.io.RandomAccessFile
import java.nio.ByteBuffer

class FinishedTracks(val videoSeconds: Double, val audioSeconds: Double?)

// A Studio recording is one file: a header, then every fragment in the order it was encoded, all of
// it inside one open-ended mdat box. If Cap dies, everything up to the last whole fragment is still
// there. Finishing writes an ordinary MP4 index after the fragments and closes the mdat box over
// them, so it costs the same however long the recording is and needs no room for a second copy.
object TrackFile {
    fun opening(): ByteArray =
        Bytes()
            .box("ftyp") {
                ascii("isom")
                u32(0x200)
                ascii("isom")
                ascii("iso2")
                ascii("avc1")
                ascii("mp41")
            }
            .apply {
                u32(1)
                ascii("mdat")
                u64(OPEN)
            }
            .toByteArray()

    fun hasVideo(file: File): Boolean =
        file.length() >= DATA_AT &&
            RandomAccessFile(file, "r").use { input ->
                scan(input).tracks.any { it.video && it.count > 0 }
            }

    fun finish(file: File): FinishedTracks {
        RandomAccessFile(file, "rw").use { io ->
            val scanned = scan(io)
            val tracks = scanned.tracks.filter { it.count > 0 }
            val video = tracks.firstOrNull { it.video } ?: throw IOException("No video in $file")
            io.setLength(scanned.end)
            io.seek(scanned.end)
            io.write(index(tracks, wide = scanned.end > UInt.MAX_VALUE.toLong()))
            io.fd.sync()
            io.seek(MDAT_SIZE_AT)
            io.writeLong(scanned.end - MDAT_AT)
            return FinishedTracks(
                video.seconds,
                tracks.firstOrNull { !it.video }?.seconds,
            )
        }
    }

    private class Scan(val tracks: List<Track>, val end: Long)

    private class Track(
        val id: Int,
        val video: Boolean,
        val timescale: Int,
        val header: ByteBuffer,
        val description: ByteArray,
    ) {
        var sizes = IntArray(1024)
        var durations = IntArray(1024)
        var syncs = BooleanArray(1024)
        var count = 0
        val chunkOffsets = ArrayList<Long>()
        val chunkSamples = ArrayList<Int>()

        val duration: Long
            get() {
                var total = 0L
                for (index in 0 until count) total += durations[index]
                return total
            }

        val seconds: Double
            get() = duration.toDouble() / timescale

        fun add(size: Int, duration: Int, sync: Boolean) {
            if (count == sizes.size) {
                sizes = sizes.copyOf(count * 2)
                durations = durations.copyOf(count * 2)
                syncs = syncs.copyOf(count * 2)
            }
            sizes[count] = size
            durations[count] = duration
            syncs[count] = sync
            count += 1
        }
    }

    private fun scan(input: RandomAccessFile): Scan {
        val length = input.length()
        if (length < DATA_AT) throw IOException("The recording has no header")
        input.seek(MDAT_AT)
        if (input.readInt() != 1 || input.readInt() != MDAT) {
            throw IOException("Not a recording")
        }
        val closed = input.readLong()
        val limit = if (closed == OPEN) length else minOf(length, MDAT_AT + closed)
        val tracks = ArrayList<Track>()
        var at = DATA_AT
        while (at + 8 <= limit) {
            input.seek(at)
            val size = input.readInt().toLong()
            val type = input.readInt()
            if (size < 8 || at + size > limit) break
            when (type) {
                FTYP -> at += size
                MOOV -> {
                    val moov = input.body(size)
                    if (moov.box("mvex") == null) break
                    tracks += track(moov)
                    at += size
                }
                MOOF -> {
                    val moof = input.body(size)
                    if (at + size + 8 > limit) break
                    val payload = input.readInt().toLong()
                    if (input.readInt() != MDAT) throw IOException("A fragment has no samples")
                    if (at + size + payload > limit) break
                    fragment(moof, tracks, at)
                    at += size + payload
                }
                else -> throw IOException("Unexpected data in the recording")
            }
        }
        return Scan(tracks, at)
    }

    private fun RandomAccessFile.body(size: Long): ByteBuffer {
        if (size > LARGEST_HEADER) throw IOException("A box is too large")
        return ByteBuffer.wrap(ByteArray(size.toInt() - 8).also(::readFully))
    }

    private fun ByteBuffer.box(type: String): ByteBuffer? {
        val wanted = ByteBuffer.wrap(type.toByteArray(Charsets.US_ASCII)).int
        var at = position()
        while (at + 8 <= limit()) {
            val size = getInt(at)
            if (size < 8 || at + size > limit()) return null
            if (getInt(at + 4) == wanted) {
                return duplicate().apply { position(at + 8).limit(at + size) }.slice()
            }
            at += size
        }
        return null
    }

    private fun ByteBuffer.path(vararg types: String): ByteBuffer =
        types.fold(this) { buffer, type ->
            buffer.box(type) ?: throw IOException("The recording has no $type")
        }

    private fun track(moov: ByteBuffer): Track {
        val trak = moov.path("trak")
        val description = trak.path("mdia", "minf", "stbl", "stsd")
        val header = trak.path("tkhd")
        return Track(
            id = header.getInt(12),
            video = trak.path("mdia", "hdlr").getInt(8) == VIDE,
            timescale = trak.path("mdia", "mdhd").getInt(12),
            header = header,
            description = ByteArray(description.remaining()).also(description::get),
        )
    }

    private fun fragment(moof: ByteBuffer, tracks: List<Track>, at: Long) {
        val traf = moof.path("traf")
        val header = traf.path("tfhd")
        val headerFlags = header.int
        val id = header.int
        val track = tracks.firstOrNull { it.id == id } ?: throw IOException("Unknown track")
        val sharedDuration = if (headerFlags and 0x8 != 0) header.int else 0
        val sharedFlags = header.int
        val run = traf.path("trun")
        val layout = run.int
        val count = run.int
        track.chunkOffsets += at + run.int
        track.chunkSamples += count
        val first = if (layout and 0x4 != 0) run.int else sharedFlags
        repeat(count) { index ->
            val duration = if (layout and 0x100 != 0) run.int else sharedDuration
            val size = run.int
            val flags =
                when {
                    layout and 0x400 != 0 -> run.int
                    index == 0 -> first
                    else -> sharedFlags
                }
            track.add(size, duration, flags and NOT_SYNC == 0)
        }
    }

    private fun index(tracks: List<Track>, wide: Boolean): ByteArray =
        Bytes()
            .box("moov") {
                fullBox("mvhd", 0, 0) {
                    zeros(8)
                    u32(MOVIE_SCALE)
                    u32(tracks.maxOf { it.movieDuration() })
                    u32(0x00010000)
                    u16(0x0100)
                    zeros(10)
                    matrix()
                    zeros(24)
                    u32(tracks.maxOf { it.id } + 1L)
                }
                for (track in tracks) {
                    box("trak") {
                        fullBox("tkhd", 0, 3) {
                            zeros(8)
                            u32(track.id.toLong())
                            zeros(4)
                            u32(track.movieDuration())
                            raw(track.header.array(track.header.limit() - TKHD_TAIL))
                        }
                        box("mdia") {
                            fullBox("mdhd", 1, 0) {
                                zeros(16)
                                u32(track.timescale.toLong())
                                u64(track.duration)
                                u16(0x55C4)
                                u16(0)
                            }
                            fullBox("hdlr", 0, 0) {
                                zeros(4)
                                ascii(if (track.video) "vide" else "soun")
                                zeros(12)
                                ascii(if (track.video) "VideoHandler" else "SoundHandler")
                                zeros(1)
                            }
                            box("minf") {
                                if (track.video) fullBox("vmhd", 0, 1) { zeros(8) }
                                else fullBox("smhd", 0, 0) { zeros(4) }
                                box("dinf") {
                                    fullBox("dref", 0, 0) {
                                        u32(1)
                                        fullBox("url ", 0, 1) {}
                                    }
                                }
                                box("stbl") {
                                    box("stsd") { raw(track.description) }
                                    samples(track, wide)
                                }
                            }
                        }
                    }
                }
            }
            .toByteArray()

    private fun Bytes.samples(track: Track, wide: Boolean) {
        val runs = ArrayList<LongArray>()
        for (index in 0 until track.count) {
            val duration = track.durations[index].toLong()
            val last = runs.lastOrNull()
            if (last != null && last[1] == duration) last[0]++ else runs += longArrayOf(1, duration)
        }
        fullBox("stts", 0, 0) {
            u32(runs.size.toLong())
            for ((samples, duration) in runs) {
                u32(samples)
                u32(duration)
            }
        }
        val syncs = (0 until track.count).filter { track.syncs[it] }
        if (syncs.size < track.count) {
            fullBox("stss", 0, 0) {
                u32(syncs.size.toLong())
                syncs.forEach { u32(it + 1L) }
            }
        }
        val chunks =
            track.chunkSamples.withIndex().filter {
                it.index == 0 || track.chunkSamples[it.index - 1] != it.value
            }
        fullBox("stsc", 0, 0) {
            u32(chunks.size.toLong())
            for ((chunk, samples) in chunks) {
                u32(chunk + 1L)
                u32(samples.toLong())
                u32(1)
            }
        }
        fullBox("stsz", 0, 0) {
            u32(0)
            u32(track.count.toLong())
            for (index in 0 until track.count) u32(track.sizes[index].toLong())
        }
        fullBox(if (wide) "co64" else "stco", 0, 0) {
            u32(track.chunkOffsets.size.toLong())
            track.chunkOffsets.forEach { if (wide) u64(it) else u32(it) }
        }
    }

    private fun Track.movieDuration(): Long = duration * MOVIE_SCALE / timescale

    private fun ByteBuffer.array(from: Int): ByteArray =
        ByteArray(limit() - from).also { duplicate().apply { position(from) }.get(it) }

    private const val FTYP = 0x66747970
    private const val MOOV = 0x6D6F6F76
    private const val MOOF = 0x6D6F6F66
    private const val MDAT = 0x6D646174
    private const val VIDE = 0x76696465
    private const val NOT_SYNC = 0x10000
    private const val OPEN = 0L
    private const val MDAT_AT = 32L
    private const val MDAT_SIZE_AT = MDAT_AT + 8
    private const val DATA_AT = MDAT_AT + 16
    private const val MOVIE_SCALE = 1_000L
    private const val LARGEST_HEADER = 16L * 1024 * 1024
    private const val TKHD_TAIL = 60
}
