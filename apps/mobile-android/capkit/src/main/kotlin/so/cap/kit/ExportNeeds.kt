package so.cap.kit

import kotlin.math.max
import kotlin.math.roundToInt
import kotlin.math.roundToLong

/** How many bytes a video takes. [exact] when it is a copy of one that is already there. */
data class ExportSize(val bytes: Long, val exact: Boolean)

/** A video some of an export's pictures are made of, and how much of its bytes they need. */
class ExportSource(val samples: SampleTimes, val share: Double)

/**
 * How many bits each picture of an export needs. The recorder already found out how busy every
 * moment is, so a still page isn't given what a scrolling one takes. [rate] is the pictures a
 * second an encoder counts on, and [most] the bits a second it ever gets. Pictures that are
 * [moving] by themselves need more than was recorded for them.
 */
class ExportNeeds(
    private val frames: List<ExportFrame>,
    private val rate: Int,
    screen: ExportSource,
    camera: ExportSource?,
    private val most: Int,
    moving: (ExportFrame) -> Boolean = { false },
) {
    private val bitrates: IntArray

    init {
        var before: ExportFrame? = null
        val bits =
            DoubleArray(frames.size) { index ->
                val frame = frames[index]
                val recorded =
                    screen.bytes(before?.screen, frame.screen) +
                        (camera?.bytes(before?.camera, frame.camera) ?: 0.0)
                before = frame
                if (moving(frame)) max(recorded * 8, MOVING * most / rate) else recorded * 8
            }
        var from = 0
        var until = 0
        var sum = 0.0
        bitrates =
            IntArray(frames.size) { index ->
                val now = frames[index].outputUs
                while (until < frames.size && frames[until].outputUs <= now + AROUND_US) sum +=
                    bits[until++]
                while (frames[from].outputUs < now - AROUND_US) sum -= bits[from++]
                (sum / (until - from) * rate).coerceIn(LEAST * most, most.toDouble()).roundToInt()
            }
    }

    /** What to ask of an encoder, in bits a second, from picture [index] on. */
    fun bitrate(index: Int): Int = bitrates[index]

    val bytes: Long = bitrates.sumOf { it.toDouble() / rate / 8 }.roundToLong()

    private fun ExportSource.bytes(before: Int?, now: Int?): Double =
        when {
            now == null || now == before -> 0.0
            before != null && now > before && now - before <= SKIPPED ->
                samples.bytes(before + 1, now + 1) * share
            else -> samples.bytes(samples.groupStart(now), samples.groupStart(now) + 1) * share
        }

    private companion object {
        /** Half a group each way, so every moment counts one whole picture. */
        const val AROUND_US = 1_000_000L
        const val LEAST = 0.08
        const val MOVING = 0.6

        /** The most samples a fast clip leaves out between two pictures. */
        const val SKIPPED = 8
    }
}
