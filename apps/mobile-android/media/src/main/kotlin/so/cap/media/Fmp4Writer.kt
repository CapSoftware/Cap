package so.cap.media

import java.io.ByteArrayOutputStream
import java.io.OutputStream
import java.nio.ByteBuffer
import java.util.concurrent.ArrayBlockingQueue

internal sealed class Fmp4Track(val timescale: Int) {
    class Video(val width: Int, val height: Int, val sps: ByteArray, val pps: ByteArray) :
        Fmp4Track(90_000)

    class Audio(val sampleRate: Int, val channels: Int, val bitrate: Int, val config: ByteArray) :
        Fmp4Track(sampleRate)
}

internal class Fmp4Fragment(
    val index: Int,
    val duration: Long,
    private val header: ByteArray,
    private val samples: SampleBuffer,
    private val recycle: (SampleBuffer) -> Unit,
) {
    val bytes: Int
        get() = header.size + samples.size

    fun writeTo(out: OutputStream) {
        out.write(header)
        out.write(samples.bytes, 0, samples.size)
    }

    fun toByteArray(): ByteArray = ByteArrayOutputStream(bytes).also(::writeTo).toByteArray()

    fun recycle() = recycle(samples)
}

internal class Fmp4Writer(
    private val track: Fmp4Track,
    private val interval: Long,
    private val trackId: Int = 1,
    private val waitsForSync: Boolean = true,
    private val onSegment: (Fmp4Fragment) -> Unit,
) {
    private val pool = ArrayBlockingQueue<SampleBuffer>(POOLED)
    private var data = SampleBuffer()
    private var sizes = IntArray(INITIAL_SAMPLES)
    private var durations = LongArray(INITIAL_SAMPLES)
    private var syncs = BooleanArray(INITIAL_SAMPLES)
    private var count = 0
    private var pending = false
    private var pendingTime = 0L
    private var start = 0L
    private var sequence = 0

    var nextMark = interval
        private set

    fun append(sample: ByteBuffer, time: Long, sync: Boolean): Boolean {
        val from = data.size
        data.put(sample)
        if (track is Fmp4Track.Video) H264.lengthPrefix(data, from)
        return close(from, time, sync)
    }

    fun append(sample: ByteArray, time: Long, sync: Boolean): Boolean {
        val from = data.size
        data.put(sample, 0, sample.size)
        return close(from, time, sync)
    }

    private fun close(from: Int, time: Long, sync: Boolean): Boolean {
        val size = data.size - from
        if (size == 0) return false
        if (!pending) {
            start = time
            nextMark = markAfter(time)
        } else {
            durations[count - 1] = time - pendingTime
            if ((sync || !waitsForSync) && time >= nextMark) {
                val next = pool.poll() ?: SampleBuffer()
                next.put(data.bytes, from, size)
                data.size = from
                flush(time, next)
            }
        }
        if (count == sizes.size) grow()
        sizes[count] = size
        syncs[count] = sync
        count += 1
        pending = true
        pendingTime = time
        return true
    }

    fun finish(end: Long) {
        if (!pending) return
        pending = false
        val duration = maxOf(1, end - pendingTime)
        durations[count - 1] = duration
        flush(pendingTime + duration, pool.poll() ?: SampleBuffer(0))
    }

    private fun grow() {
        sizes = sizes.copyOf(count * 2)
        durations = durations.copyOf(count * 2)
        syncs = syncs.copyOf(count * 2)
    }

    private fun markAfter(time: Long) = (time / interval + 1) * interval

    private fun flush(end: Long, next: SampleBuffer) {
        sequence += 1
        val moofSize = moof(0).size
        val header =
            Bytes()
                .apply {
                    raw(moof(moofSize + 8))
                    u32(8L + data.size)
                    ascii("mdat")
                }
                .toByteArray()
        val fragment = Fmp4Fragment(sequence, end - start, header, data, ::recycle)
        data = next
        count = 0
        start = end
        nextMark = markAfter(end)
        onSegment(fragment)
    }

    private fun recycle(buffer: SampleBuffer) {
        buffer.size = 0
        pool.offer(buffer)
    }

    private fun moof(dataOffset: Int): ByteArray {
        val defaultFlags = if (track is Fmp4Track.Video) DEPENDENT else SYNC
        val flags = List(count) { if (syncs[it]) SYNC else DEPENDENT }
        val firstOnly = flags.drop(1).all { it == defaultFlags } && flags[0] != defaultFlags
        val perSample = !firstOnly && flags.any { it != defaultFlags }
        val uniform = (0 until count).all { durations[it] == durations[0] }
        return Bytes()
            .box("moof") {
                fullBox("mfhd", 0, 0) { u32(sequence.toLong()) }
                box("traf") {
                    fullBox("tfhd", 0, 0x020020 or (if (uniform) 0x8 else 0)) {
                        u32(trackId.toLong())
                        if (uniform) u32(durations[0])
                        u32(defaultFlags)
                    }
                    fullBox("tfdt", 1, 0) { u64(start) }
                    val layout =
                        0x201 or
                            (if (uniform) 0 else 0x100) or
                            (if (firstOnly) 0x4 else 0) or
                            (if (perSample) 0x400 else 0)
                    fullBox("trun", 0, layout) {
                        u32(count.toLong())
                        u32(dataOffset.toLong())
                        if (firstOnly) u32(flags[0])
                        for (index in 0 until count) {
                            if (!uniform) u32(durations[index])
                            u32(sizes[index].toLong())
                            if (perSample) u32(flags[index])
                        }
                    }
                }
            }
            .toByteArray()
    }

    fun initialization(): ByteArray =
        Bytes()
            .box("ftyp") {
                ascii("iso5")
                u32(1)
                ascii("isom")
                ascii("iso5")
                ascii("cmfc")
            }
            .box("moov") {
                fullBox("mvhd", 0, 0) {
                    zeros(8)
                    u32(1000)
                    u32(0)
                    u32(0x00010000)
                    u16(0x0100)
                    zeros(10)
                    matrix()
                    zeros(24)
                    u32(trackId + 1L)
                }
                box("trak") {
                    fullBox("tkhd", 0, 3) {
                        zeros(8)
                        u32(trackId.toLong())
                        zeros(20)
                        u16(if (track is Fmp4Track.Audio) 0x0100 else 0)
                        zeros(2)
                        matrix()
                        u32(if (track is Fmp4Track.Video) track.width.toLong() shl 16 else 0)
                        u32(if (track is Fmp4Track.Video) track.height.toLong() shl 16 else 0)
                    }
                    box("mdia") {
                        fullBox("mdhd", 0, 0) {
                            zeros(8)
                            u32(track.timescale.toLong())
                            u32(0)
                            u16(0x55C4)
                            u16(0)
                        }
                        fullBox("hdlr", 0, 0) {
                            zeros(4)
                            ascii(if (track is Fmp4Track.Video) "vide" else "soun")
                            zeros(12)
                            ascii(if (track is Fmp4Track.Video) "VideoHandler" else "SoundHandler")
                            zeros(1)
                        }
                        box("minf") {
                            if (track is Fmp4Track.Video) {
                                fullBox("vmhd", 0, 1) { zeros(8) }
                            } else {
                                fullBox("smhd", 0, 0) { zeros(4) }
                            }
                            box("dinf") {
                                fullBox("dref", 0, 0) {
                                    u32(1)
                                    fullBox("url ", 0, 1) {}
                                }
                            }
                            box("stbl") {
                                fullBox("stsd", 0, 0) {
                                    u32(1)
                                    when (track) {
                                        is Fmp4Track.Video -> avc1(track)
                                        is Fmp4Track.Audio -> mp4a(track)
                                    }
                                }
                                fullBox("stts", 0, 0) { u32(0) }
                                fullBox("stsc", 0, 0) { u32(0) }
                                fullBox("stsz", 0, 0) { zeros(8) }
                                fullBox("stco", 0, 0) { u32(0) }
                            }
                        }
                    }
                }
                box("mvex") {
                    fullBox("trex", 0, 0) {
                        u32(trackId.toLong())
                        u32(1)
                        zeros(12)
                    }
                }
            }
            .toByteArray()

    private fun Bytes.avc1(video: Fmp4Track.Video) =
        box("avc1") {
            zeros(6)
            u16(1)
            zeros(16)
            u16(video.width)
            u16(video.height)
            u32(0x00480000)
            u32(0x00480000)
            zeros(4)
            u16(1)
            zeros(32)
            u16(0x0018)
            u16(0xFFFF)
            box("avcC") {
                u8(1)
                raw(video.sps.copyOfRange(1, 4))
                u8(0xFF)
                u8(0xE1)
                u16(video.sps.size)
                raw(video.sps)
                u8(1)
                u16(video.pps.size)
                raw(video.pps)
                if (video.sps[1].toInt() == HIGH_PROFILE) {
                    u8(0xFD)
                    u8(0xF8)
                    u8(0xF8)
                    u8(0)
                }
            }
        }

    private fun Bytes.mp4a(audio: Fmp4Track.Audio) =
        box("mp4a") {
            zeros(6)
            u16(1)
            zeros(8)
            u16(audio.channels)
            u16(16)
            zeros(4)
            u32(audio.sampleRate.toLong() shl 16)
            fullBox("esds", 0, 0) {
                u8(0x03)
                u8(23 + audio.config.size)
                zeros(3)
                u8(0x04)
                u8(15 + audio.config.size)
                u8(0x40)
                u8(0x15)
                zeros(3)
                u32(audio.bitrate.toLong())
                u32(audio.bitrate.toLong())
                u8(0x05)
                u8(audio.config.size)
                raw(audio.config)
                u8(0x06)
                u8(1)
                u8(2)
            }
        }

    private companion object {
        const val SYNC = 0x02000000L
        const val DEPENDENT = 0x01010000L
        const val HIGH_PROFILE = 100
        const val POOLED = 2
        const val INITIAL_SAMPLES = 256
    }
}

internal class Bytes {
    private val out = ByteArrayOutputStream()

    fun u8(value: Int) = out.write(value)

    fun u16(value: Int) {
        u8(value ushr 8)
        u8(value)
    }

    fun u32(value: Long) {
        u16((value ushr 16).toInt())
        u16(value.toInt())
    }

    fun u64(value: Long) {
        u32(value ushr 32)
        u32(value)
    }

    fun zeros(count: Int) = repeat(count) { u8(0) }

    fun raw(bytes: ByteArray) = out.write(bytes, 0, bytes.size)

    fun ascii(text: String) = raw(text.toByteArray(Charsets.US_ASCII))

    fun matrix() {
        u32(0x00010000)
        zeros(12)
        u32(0x00010000)
        zeros(12)
        u32(0x40000000)
    }

    fun box(type: String, body: Bytes.() -> Unit): Bytes {
        val content = Bytes().apply(body).toByteArray()
        u32(content.size + 8L)
        ascii(type)
        raw(content)
        return this
    }

    fun fullBox(type: String, version: Int, flags: Int, body: Bytes.() -> Unit) =
        box(type) {
            u8(version)
            u8(flags ushr 16)
            u16(flags)
            body()
        }

    fun toByteArray(): ByteArray = out.toByteArray()
}
