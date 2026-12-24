package so.cap.kit

import java.io.File
import java.io.IOException
import java.io.OutputStream
import java.io.RandomAccessFile
import java.nio.ByteBuffer
import kotlinx.coroutines.Deferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.coroutineScope

/**
 * Keeps a page's pixels on disk while it grows, in whatever order its rows arrive. [file] loses its
 * name at once, so its room comes back however this ends, even if Cap is killed.
 */
class PageSpool(file: File, val width: Int) : AutoCloseable {
    private val storage =
        RandomAccessFile(file, "rw").apply {
            setLength(0)
            file.delete()
        }
    private val channel = storage.channel
    private val stride = width * 4
    private var base = 0
    private var places = IntArray(4096) { -1 }
    private var stored = 0

    fun clear() {
        channel.truncate(0)
        channel.position(0)
        places.fill(-1)
        base = 0
        stored = 0
    }

    /** Stores [copy] from a frame whose pixels start at [offset] in [frame], [rowBytes] apart. */
    fun write(copy: PageCopy, frame: ByteBuffer, offset: Int, rowBytes: Int) {
        reserve(copy.pageTop, copy.pageTop + copy.rows)
        val source = frame.duplicate()
        if (rowBytes == stride) {
            source.limit(offset + (copy.frameTop + copy.rows) * rowBytes)
            source.position(offset + copy.frameTop * rowBytes)
            drain(source)
        } else {
            val strip = ByteBuffer.allocateDirect(minOf(STRIP, copy.rows) * stride)
            for (row in copy.frameTop until copy.frameTop + copy.rows) {
                source.limit(offset + row * rowBytes + stride)
                source.position(offset + row * rowBytes)
                strip.put(source)
                if (!strip.hasRemaining()) flush(strip)
            }
            flush(strip)
        }
        for (row in 0 until copy.rows) places[copy.pageTop + row - base] = stored + row
        stored += copy.rows
    }

    /** Rows [top] until [end] as a PNG, without ever holding more than a few strips of them. */
    suspend fun save(top: Int, end: Int, output: OutputStream, onRow: (Int) -> Unit = {}) =
        coroutineScope {
            val writer = PngWriter(output, width, end - top, alpha = false)
            val packing = ArrayDeque<Pair<Int, Deferred<PngStrip>>>()
            var from = top
            while (from < end || packing.isNotEmpty()) {
                while (from < end && packing.size < PARALLEL) {
                    val rows = minOf(STRIP, end - from)
                    val pixels = rgb(from, rows)
                    val last = from + rows == end
                    packing +=
                        from + rows to
                            async(Dispatchers.Default) {
                                PngWriter.pack(pixels, width, rows, alpha = false, last, LEVEL)
                            }
                    from += rows
                }
                val (row, strip) = packing.removeFirst()
                writer.write(strip.await(), last = row == end)
                onRow(row - top)
            }
        }

    /** Red, green and blue of [rows] rows from [from] on. */
    fun rgb(from: Int, rows: Int): ByteArray {
        val strip = ByteBuffer.allocate(rows * stride)
        var at = 0
        while (at < rows) {
            val place = places.getOrElse(from + at - base) { -1 }
            if (place < 0) throw IOException("Row ${from + at} was never stored")
            var run = 1
            while (at + run < rows && places[from + at + run - base] == place + run) run++
            strip.limit((at + run) * stride)
            var position = place.toLong() * stride
            while (strip.hasRemaining()) {
                val count = channel.read(strip, position)
                if (count < 0) throw IOException("The page was cut short")
                position += count
            }
            at += run
        }
        val packed = strip.array()
        val pixels = ByteArray(rows * width * 3)
        var into = 0
        for (index in packed.indices step 4) {
            pixels[into++] = packed[index]
            pixels[into++] = packed[index + 1]
            pixels[into++] = packed[index + 2]
        }
        return pixels
    }

    override fun close() = storage.close()

    private fun flush(strip: ByteBuffer) {
        strip.flip()
        drain(strip)
        strip.clear()
    }

    private fun drain(source: ByteBuffer) {
        while (source.hasRemaining()) channel.write(source)
    }

    private fun reserve(from: Int, to: Int) {
        if (from >= base && to - base <= places.size) return
        val head = if (from < base) places.size / 2 else 0
        val next = minOf(base, from) - head
        val shift = base - next
        val grown = IntArray(maxOf(to - next, places.size + shift) + places.size / 2) { -1 }
        places.copyInto(grown, shift)
        places = grown
        base = next
    }

    private companion object {
        const val STRIP = 256
        const val PARALLEL = 4
        const val LEVEL = 4
    }
}
