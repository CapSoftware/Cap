package so.cap.media

import android.media.MediaCodecInfo.CodecProfileLevel
import java.nio.ByteBuffer

object H264 {
    const val SPS = 7
    const val PPS = 8

    fun type(unit: ByteArray): Int = unit[0].toInt() and 0x1F

    fun units(stream: ByteBuffer): List<ByteArray> {
        val bytes = ByteArray(stream.remaining()).also(stream.duplicate()::get)
        val units = ArrayList<ByteArray>()
        eachUnit(bytes, 0, bytes.size) { _, start, end -> units += bytes.copyOfRange(start, end) }
        return units
    }

    // Rewrites the start codes in bytes[from, to) as lengths and drops parameter sets, which live
    // in
    // the track header. Encoders put four-byte start codes between units, so nothing has to move;
    // the rare other layouts go through a copy. Returns where the sample now ends.
    internal fun lengthPrefix(buffer: SampleBuffer, from: Int): Int {
        val bytes = buffer.bytes
        val to = buffer.size
        var inPlace = true
        var next = from
        var last = from
        eachUnit(bytes, from, to) { code, start, end ->
            val parameters = isParameterSet(bytes[start])
            if (start - code != 4 || code != next || parameters) inPlace = false
            next = end
            last = end
        }
        if (inPlace) {
            eachUnit(bytes, from, to) { code, start, end ->
                val length = end - start
                bytes[code] = (length ushr 24).toByte()
                bytes[code + 1] = (length ushr 16).toByte()
                bytes[code + 2] = (length ushr 8).toByte()
                bytes[code + 3] = length.toByte()
            }
            buffer.size = last
            return last
        }
        val source = bytes.copyOfRange(from, to)
        buffer.size = from
        eachUnit(source, 0, source.size) { _, start, end ->
            if (isParameterSet(source[start])) return@eachUnit
            buffer.u32(end - start)
            buffer.put(source, start, end - start)
        }
        return buffer.size
    }

    private fun isParameterSet(header: Byte): Boolean {
        val type = header.toInt() and 0x1F
        return type == SPS || type == PPS
    }

    private inline fun eachUnit(
        bytes: ByteArray,
        from: Int,
        to: Int,
        unit: (code: Int, start: Int, end: Int) -> Unit,
    ) {
        var code = -1
        var start = -1
        var at = from + 2
        while (at < to) {
            val value = bytes[at].toInt()
            if (value and 0xFE != 0) {
                at += 3
            } else if (value == 0) {
                at += 1
            } else {
                if (bytes[at - 1] == ZERO && bytes[at - 2] == ZERO) {
                    val found = at - 2
                    val first = if (found > from && bytes[found - 1] == ZERO) found - 1 else found
                    if (start >= 0) {
                        val end = trimmed(bytes, start, found)
                        if (end > start) unit(code, start, end)
                    }
                    code = first
                    start = at + 1
                }
                at += 3
            }
        }
        if (start in 0 until to) {
            val end = trimmed(bytes, start, to)
            if (end > start) unit(code, start, end)
        }
    }

    private fun trimmed(bytes: ByteArray, start: Int, limit: Int): Int {
        var end = limit
        while (end > start && bytes[end - 1] == ZERO) end -= 1
        return end
    }

    fun level(width: Int, height: Int, fps: Int): Int {
        val frame = ((width + 15) / 16) * ((height + 15) / 16)
        val rate = frame * fps
        return when {
            frame <= 1_620 && rate <= 40_500 -> CodecProfileLevel.AVCLevel3
            frame <= 3_600 && rate <= 108_000 -> CodecProfileLevel.AVCLevel31
            frame <= 5_120 && rate <= 216_000 -> CodecProfileLevel.AVCLevel32
            frame <= 8_192 && rate <= 245_760 -> CodecProfileLevel.AVCLevel4
            frame <= 8_704 && rate <= 522_240 -> CodecProfileLevel.AVCLevel42
            frame <= 22_080 && rate <= 589_824 -> CodecProfileLevel.AVCLevel5
            frame <= 36_864 && rate <= 983_040 -> CodecProfileLevel.AVCLevel51
            else -> CodecProfileLevel.AVCLevel52
        }
    }

    private const val ZERO: Byte = 0
}

internal class SampleBuffer(capacity: Int = 256 * 1024) {
    var bytes = ByteArray(capacity)
        private set

    var size = 0

    fun put(source: ByteBuffer) {
        val count = source.remaining()
        reserve(count)
        source.get(bytes, size, count)
        size += count
    }

    fun put(source: ByteArray, from: Int, count: Int) {
        reserve(count)
        source.copyInto(bytes, size, from, from + count)
        size += count
    }

    fun u32(value: Int) {
        reserve(4)
        bytes[size] = (value ushr 24).toByte()
        bytes[size + 1] = (value ushr 16).toByte()
        bytes[size + 2] = (value ushr 8).toByte()
        bytes[size + 3] = value.toByte()
        size += 4
    }

    private fun reserve(count: Int) {
        if (size + count <= bytes.size) return
        bytes = bytes.copyOf(maxOf(size + count, bytes.size * 2))
    }
}
