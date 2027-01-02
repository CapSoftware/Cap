package so.cap.kit

import java.io.Closeable
import java.io.DataInputStream
import java.io.EOFException
import java.io.IOException
import java.io.InputStream
import java.io.OutputStream
import java.nio.ByteBuffer
import java.util.zip.Adler32
import java.util.zip.CRC32
import java.util.zip.DataFormatException
import java.util.zip.Deflater
import java.util.zip.Inflater
import kotlin.math.abs
import kotlin.math.min

private val SIGNATURE = byteArrayOf(0x89.toByte(), 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A)
private const val HEADER = 0x49484452
private const val DATA = 0x49444154
private const val END = 0x49454E44
private const val OPAQUE = 2
private const val TRANSPARENT = 6

class PngStrip(val bytes: ByteArray, val size: Int, val checksum: Long, val length: Long)

// Strips are compressed apart from each other, so several threads can make one picture and no more
// than a few strips are ever in memory.
class PngWriter(
    private val output: OutputStream,
    private val width: Int,
    height: Int,
    alpha: Boolean,
) {
    private var checksum = 1L

    init {
        output.write(SIGNATURE)
        val header =
            ByteBuffer.allocate(13)
                .putInt(width)
                .putInt(height)
                .put(8)
                .put((if (alpha) TRANSPARENT else OPAQUE).toByte())
                .put(0)
                .put(0)
                .put(0)
        chunk(HEADER, header.array(), 13)
    }

    private var first = true

    fun write(strip: PngStrip, last: Boolean) {
        val lead = if (first) byteArrayOf(0x78, 0x01) else ByteArray(0)
        first = false
        checksum = combined(checksum, strip.checksum, strip.length)
        val tail =
            if (last) ByteBuffer.allocate(4).putInt(checksum.toInt()).array() else ByteArray(0)
        val bytes = lead + strip.bytes.copyOf(strip.size) + tail
        chunk(DATA, bytes, bytes.size)
        if (last) chunk(END, ByteArray(0), 0)
    }

    private fun chunk(type: Int, bytes: ByteArray, size: Int) {
        val name = ByteBuffer.allocate(4).putInt(type).array()
        val crc = CRC32()
        crc.update(name)
        crc.update(bytes, 0, size)
        output.write(ByteBuffer.allocate(4).putInt(size).array())
        output.write(name)
        output.write(bytes, 0, size)
        output.write(ByteBuffer.allocate(4).putInt(crc.value.toInt()).array())
    }

    companion object {
        private const val ADLER = 65521L

        fun pack(
            pixels: ByteArray,
            width: Int,
            rows: Int,
            alpha: Boolean,
            last: Boolean,
            level: Int,
        ): PngStrip {
            val depth = if (alpha) 4 else 3
            val stride = width * depth
            val filtered = ByteArray((stride + 1) * rows)
            val across = ByteArray(stride)
            for (row in 0 until rows) {
                val from = row * stride
                val to = row * (stride + 1)
                var acrossCost = 0
                for (index in 0 until stride) {
                    val before = if (index < depth) 0 else pixels[from + index - depth].toInt()
                    val value = (pixels[from + index] - before).toByte()
                    across[index] = value
                    acrossCost += abs(value.toInt())
                }
                var downCost = Int.MAX_VALUE
                if (row > 0) {
                    downCost = 0
                    for (index in 0 until stride) {
                        val value = (pixels[from + index] - pixels[from + index - stride]).toByte()
                        filtered[to + 1 + index] = value
                        downCost += abs(value.toInt())
                    }
                }
                if (downCost <= acrossCost) filtered[to] = 2
                else {
                    filtered[to] = 1
                    across.copyInto(filtered, to + 1)
                }
            }
            val adler = Adler32().apply { update(filtered) }
            val deflater = Deflater(level, true)
            try {
                deflater.setInput(filtered)
                if (last) deflater.finish()
                var packed = ByteArray(filtered.size / 8 + 256)
                var size = 0
                while (true) {
                    val flush = if (last) Deflater.NO_FLUSH else Deflater.SYNC_FLUSH
                    val made = deflater.deflate(packed, size, packed.size - size, flush)
                    size += made
                    if (if (last) deflater.finished() else size < packed.size) break
                    packed = packed.copyOf(packed.size * 2)
                }
                return PngStrip(packed, size, adler.value, filtered.size.toLong())
            } finally {
                deflater.end()
            }
        }

        fun combined(first: Long, second: Long, length: Long): Long {
            val rest = length % ADLER
            val low = first and 0xFFFF
            val sum = (low + (second and 0xFFFF) + ADLER - 1) % ADLER
            val high =
                (rest * low + (first shr 16 and 0xFFFF) + (second shr 16 and 0xFFFF) + ADLER -
                    rest) % ADLER
            return (high shl 16) or sum
        }
    }
}

class PngReader private constructor(input: InputStream) : Closeable {
    private val input = DataInputStream(input)
    private val inflater = Inflater()
    private val buffer = ByteArray(1 shl 16)
    private var left = 0
    private val depth: Int
    private var line: ByteArray
    private var above: ByteArray
    private val filter = ByteArray(1)
    private var row = 0

    val width: Int
    val height: Int

    init {
        val signature = ByteArray(SIGNATURE.size)
        this.input.readFully(signature)
        if (!signature.contentEquals(SIGNATURE)) throw IOException("Not a PNG")
        val size = this.input.readInt()
        if (this.input.readInt() != HEADER || size != 13) throw IOException("No PNG header")
        width = this.input.readInt()
        height = this.input.readInt()
        val bits = this.input.readUnsignedByte()
        val type = this.input.readUnsignedByte()
        this.input.readUnsignedShort()
        val interlaced = this.input.readUnsignedByte()
        this.input.readInt()
        if (bits != 8 || interlaced != 0 || (type != OPAQUE && type != TRANSPARENT))
            throw IOException("This kind of PNG is read by the system")
        depth = if (type == TRANSPARENT) 4 else 3
        line = ByteArray(width * depth)
        above = ByteArray(width * depth)
    }

    fun read(into: IntArray, rows: Int): Int {
        var read = 0
        while (read < rows && row < height) {
            inflate(filter)
            inflate(line)
            unfilter(filter[0].toInt())
            val from = read * width
            var index = 0
            for (x in 0 until width) {
                val alpha = if (depth == 4) line[index + 3].toInt() and 0xFF else 0xFF
                into[from + x] =
                    (alpha shl 24) or
                        (line[index].toInt() and 0xFF shl 16) or
                        (line[index + 1].toInt() and 0xFF shl 8) or
                        (line[index + 2].toInt() and 0xFF)
                index += depth
            }
            val finished = line
            line = above
            above = finished
            row++
            read++
        }
        return read
    }

    private fun unfilter(kind: Int) {
        val size = line.size
        when (kind) {
            0 -> Unit
            1 ->
                for (index in depth until size) line[index] =
                    (line[index] + line[index - depth]).toByte()
            2 -> for (index in 0 until size) line[index] = (line[index] + above[index]).toByte()
            3 ->
                for (index in 0 until size) {
                    val before = if (index < depth) 0 else line[index - depth].toInt() and 0xFF
                    val over = above[index].toInt() and 0xFF
                    line[index] = (line[index] + (before + over) / 2).toByte()
                }
            4 ->
                for (index in 0 until size) {
                    val a = if (index < depth) 0 else line[index - depth].toInt() and 0xFF
                    val b = above[index].toInt() and 0xFF
                    val c = if (index < depth) 0 else above[index - depth].toInt() and 0xFF
                    val pa = abs(b - c)
                    val pb = abs(a - c)
                    val pc = abs(a + b - 2 * c)
                    val guess = if (pa <= pb && pa <= pc) a else if (pb <= pc) b else c
                    line[index] = (line[index] + guess).toByte()
                }
            else -> throw IOException("Unknown PNG filter $kind")
        }
    }

    private fun inflate(into: ByteArray) {
        var size = 0
        while (size < into.size) {
            val made =
                try {
                    inflater.inflate(into, size, into.size - size)
                } catch (error: DataFormatException) {
                    throw IOException("Damaged PNG", error)
                }
            size += made
            if (made == 0) {
                if (inflater.finished() || inflater.needsDictionary()) throw EOFException()
                feed()
            }
        }
    }

    private fun feed() {
        while (left == 0) {
            val size = input.readInt()
            when (input.readInt()) {
                DATA -> {
                    left = size
                    if (size == 0) input.readInt()
                }
                END -> throw EOFException()
                else -> skip(size + 4)
            }
        }
        val count = input.read(buffer, 0, min(buffer.size, left))
        if (count < 0) throw EOFException()
        left -= count
        if (left == 0) input.readInt()
        inflater.setInput(buffer, 0, count)
    }

    private fun skip(size: Int) {
        var rest = size
        while (rest > 0) {
            val skipped = input.skipBytes(rest)
            if (skipped <= 0) throw EOFException()
            rest -= skipped
        }
    }

    override fun close() {
        inflater.end()
        input.close()
    }

    companion object {
        fun open(input: InputStream): PngReader? =
            try {
                PngReader(input)
            } catch (_: IOException) {
                input.close()
                null
            }
    }
}
