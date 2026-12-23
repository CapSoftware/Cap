package so.cap.kit

import java.io.Closeable
import java.io.File
import java.io.RandomAccessFile
import java.nio.ByteBuffer
import java.nio.ByteOrder

class SpeechPiece(val spans: List<EditRange>, val until: Double) {
    val duration: Double = spans.sumOf { it.duration }

    fun sourceTime(heard: Double): Double {
        var remaining = heard.coerceAtLeast(0.0)
        for (span in spans) {
            if (remaining <= span.duration) return span.start + remaining
            remaining -= span.duration
        }
        return spans.lastOrNull()?.end ?: until
    }
}

/**
 * Cuts a recording into pieces a speech model can read one at a time. The first piece is short so
 * the first words come quickly, the later ones are long because the model is more accurate with
 * context. Pieces end at a quiet moment, and long silences are left out.
 */
object SpeechPieces {
    val LENGTHS = listOf(8.0, 14.0, 28.0)
    private const val LATEST_SPLIT = 0.6
    private const val LONG_SILENCE = 1.2
    private const val EDGE = 0.4
    private const val WINDOW = 15

    fun wanted(piece: Int): Double = LENGTHS.getOrElse(piece) { LENGTHS.last() }

    /** Null when [sound] does not reach far enough yet to know where the piece should end. */
    fun next(sound: SoundLevels, from: Double, wanted: Double, complete: Boolean): SpeechPiece? {
        val first = (from / SoundLevels.STEP).toInt().coerceIn(0, sound.count)
        val threshold = Silence.threshold(sound)
        val longSilence = (LONG_SILENCE / SoundLevels.STEP).toInt()
        val edge = (EDGE / SoundLevels.STEP).toInt()
        val capacity = (wanted / SoundLevels.STEP).toInt()
        val spans = mutableListOf<IntRange>()
        var start = first
        var length = 0
        var index = first
        var quiet = first
        while (index < sound.count && length + index - start < capacity) {
            if (sound.decibels(index) >= threshold) {
                index++
                quiet = index
                continue
            }
            while (index < sound.count && sound.decibels(index) < threshold) index++
            val lasting = index - quiet
            if (lasting < longSilence) {
                quiet = index
                continue
            }
            if (index == sound.count && !complete) return null
            val stop = if (quiet == first) first else quiet + edge
            if (stop > start) {
                spans += start until stop
                length += stop - start
            }
            start = if (index == sound.count) index else index - edge
            if (length >= capacity * LATEST_SPLIT) return piece(spans, start)
            quiet = index
        }
        if (index == sound.count) {
            if (!complete) return null
            if (index > start) spans += start until index
            return piece(spans, sound.count, sound.duration)
        }
        val split = split(sound, start, minOf(index, sound.count), length, capacity)
        spans += start until split
        return piece(spans, split)
    }

    private fun split(sound: SoundLevels, start: Int, end: Int, length: Int, capacity: Int): Int {
        val earliest =
            maxOf(start + WINDOW, start + (capacity * LATEST_SPLIT).toInt() - length)
                .coerceAtMost(end)
        var best = end
        var lowest = Double.POSITIVE_INFINITY
        for (frame in earliest..end - WINDOW) {
            var level = 0.0
            for (near in frame - WINDOW until frame + WINDOW) level += sound.decibels(near)
            if (level <= lowest) {
                lowest = level
                best = frame
            }
        }
        return best
    }

    private fun piece(
        spans: List<IntRange>,
        until: Int,
        end: Double = until * SoundLevels.STEP,
    ): SpeechPiece =
        SpeechPiece(
            spans.map { EditRange(it.first * SoundLevels.STEP, (it.last + 1) * SoundLevels.STEP) },
            end,
        )
}

/** Speech audio waiting to be read, kept in a file so an hour of it does not sit in memory. */
class SpeechSpool(private val file: File, private val rate: Int) : Closeable {
    private val storage = RandomAccessFile(file, "rw").apply { setLength(0) }
    private val meter = SoundMeter(rate)
    private var bytes = ByteBuffer.allocate(0)

    val seconds: Double
        @Synchronized get() = meter.seconds

    @Synchronized fun levels(): SoundLevels = meter.levels()

    @Synchronized
    fun add(samples: FloatArray) {
        meter.add(samples)
        val buffer = buffer(samples.size)
        for (sample in samples) {
            buffer.putShort((sample.coerceIn(-1f, 1f) * Short.MAX_VALUE).toInt().toShort())
        }
        storage.seek(storage.length())
        storage.write(buffer.array(), 0, samples.size * Short.SIZE_BYTES)
    }

    @Synchronized
    fun read(piece: SpeechPiece): FloatArray {
        val parts =
            piece.spans.map { span ->
                val first = (span.start * rate).toLong()
                val last = minOf((span.end * rate).toLong(), storage.length() / Short.SIZE_BYTES)
                first to (last - first).coerceAtLeast(0).toInt()
            }
        val samples = FloatArray(parts.sumOf { it.second })
        var written = 0
        for ((first, count) in parts) {
            val buffer = buffer(count)
            storage.seek(first * Short.SIZE_BYTES)
            storage.readFully(buffer.array(), 0, count * Short.SIZE_BYTES)
            repeat(count) { samples[written++] = buffer.getShort() / Short.MAX_VALUE.toFloat() }
        }
        return samples
    }

    @Synchronized
    override fun close() {
        storage.close()
        file.delete()
    }

    private fun buffer(samples: Int): ByteBuffer {
        val size = samples * Short.SIZE_BYTES
        if (bytes.capacity() < size) {
            bytes = ByteBuffer.allocate(size).order(ByteOrder.LITTLE_ENDIAN)
        }
        bytes.clear()
        return bytes
    }
}
