package so.cap.kit

import kotlin.math.max
import kotlin.math.min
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

    /** What the pictures are likely to take, in bytes. */
    val bytes: Long

    init {
        val whole = DoubleArray(frames.size)
        val changes = DoubleArray(frames.size)
        var before: ExportFrame? = null
        frames.forEachIndexed { index, frame ->
            for ((source, last, now) in
                listOf(
                    Triple(screen, before?.screen, frame.screen),
                    Triple(camera, before?.camera, frame.camera),
                )) {
                if (source == null || now == null) continue
                val samples = source.samples
                val group = samples.groupStart(now)
                val picture = samples.bytes(group, group + 1) * 8 * source.share
                whole[index] += picture * 1_000_000 / GROUP_US / rate
                if (now == last) continue
                changes[index] +=
                    if (last != null && now > last && now - last <= SKIPPED)
                        samples.bytes(max(last, group) + 1, now + 1) * 8 * source.share
                    else picture
            }
            if (moving(frame)) changes[index] = max(changes[index], MOVING * most / rate)
            before = frame
        }
        val still = average(whole, GROUP_US / 2)
        val motion = average(changes, MOMENT_US)
        val wanted = DoubleArray(frames.size) { (still[it] + motion[it] * SPARE) * rate }
        val lasting = average(wanted, GROUP_US)
        bitrates =
            IntArray(frames.size) { index ->
                (wanted[index] * min(1.0, most / lasting[index]))
                    .coerceIn(LEAST * most, BURST * most)
                    .roundToInt()
            }
        bytes =
            (frames.indices.sumOf { min(still[it] + motion[it], bitrates[it].toDouble() / rate) } /
                    8)
                .roundToLong()
    }

    /** What pictures get on average from [around] before each one to as long after it. */
    private fun average(bits: DoubleArray, around: Long): DoubleArray {
        var from = 0
        var until = 0
        var sum = 0.0
        return DoubleArray(frames.size) { index ->
            val now = frames[index].outputUs
            while (until < frames.size && frames[until].outputUs <= now + around) sum +=
                bits[until++]
            while (frames[from].outputUs < now - around) sum -= bits[from++]
            sum / (until - from)
        }
    }

    /** What to ask of an encoder, in bits a second, from picture [index] on. */
    fun bitrate(index: Int): Int = bitrates[index]

    private companion object {
        /** An encoder makes a whole picture this often. */
        const val GROUP_US = 2_000_000L
        const val MOMENT_US = 200_000L

        /** Pictures that move lose detail each time they are compressed, unless they get more. */
        const val SPARE = 1.8
        const val LEAST = 0.05
        const val MOVING = 0.75

        /** What a fast scroll may take for a moment, as the recorder allows it to. */
        const val BURST = 2.5

        /** The most samples a fast clip leaves out between two pictures. */
        const val SKIPPED = 8
    }
}
