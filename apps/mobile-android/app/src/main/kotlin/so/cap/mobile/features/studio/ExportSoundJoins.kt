package so.cap.mobile.features.studio

import android.content.Context
import android.media.MediaFormat
import android.util.Log
import java.nio.ByteBuffer
import java.nio.ByteOrder
import kotlin.math.abs
import kotlin.math.max
import kotlin.math.min
import so.cap.kit.CopiedSound
import so.cap.kit.MadeSound
import so.cap.kit.SoundPlan
import so.cap.kit.SoundRange

/**
 * Writes an edit's sound as the recording's own packets, with new ones only around its cuts and in
 * clips at another speed.
 */
internal class JoinedSound(
    private val context: Context,
    private val recording: TrackReader,
    private val clips: List<SoundRange>,
) {
    private val rate = recording.format.getInteger(MediaFormat.KEY_SAMPLE_RATE)
    private val channels = recording.format.getInteger(MediaFormat.KEY_CHANNEL_COUNT)
    private val start = frame(recording.timeUs)
    private val packet = ByteBuffer.allocateDirect(MAXIMUM_PACKET)

    /** False, with nothing written, when this recording's packets can't be joined to new ones. */
    fun write(out: Mp4Output): Boolean {
        val plan = SoundPlan.of(clips, start, packets(), fadeFrames(rate)) ?: return false
        val joins = Joins(plan)
        if (plan.parts.any { it is MadeSound } && !joins.make()) return false
        out.startSound(recording.format)
        for (part in plan.parts) {
            for (index in part.first until part.end) {
                out.sound(joins.packet(index), microseconds(plan.frame(index)))
            }
        }
        out.endSound(microseconds(plan.length))
        return true
    }

    /** How many packets there are, or none when some are missing in between. */
    private fun packets(): Int {
        var count = 0
        while (!recording.ended) {
            if (!isAt(count)) return 0
            count++
            recording.advance()
        }
        return count
    }

    /** Times are whole microseconds, which can be a frame off. */
    private fun isAt(packet: Int) =
        abs(frame(recording.timeUs) - start - packet.toLong() * SoundPlan.PACKET) <= 1

    private fun frame(timeUs: Long) = Math.floorDiv(timeUs * rate + 500_000, 1_000_000L)

    private fun microseconds(frame: Long) = Math.floorDiv(frame * 1_000_000, rate.toLong())

    private inner class Joins(private val plan: SoundPlan) {
        private val made = HashMap<Int, ByteBuffer>()
        private var next = -1

        /** Packet [index] of the edit. It lasts until the next is asked for. */
        fun packet(index: Int): ByteBuffer {
            made[index]?.let {
                return it.duplicate()
            }
            val part =
                plan.parts.first { index < it.end } as? CopiedSound
                    ?: error("Packet $index was not made")
            val from = part.from + index - part.first
            if (from != next) {
                recording.seek(microseconds(start + from.toLong() * SoundPlan.PACKET))
                while (!recording.ended && !isAt(from)) recording.advance()
            }
            check(!recording.ended) { "Packet $from is missing" }
            packet.clear()
            packet.limit(recording.read(packet).coerceAtLeast(0))
            recording.advance()
            next = from + 1
            return packet
        }

        /**
         * Compresses every made part one after another, each with the sound around it so its
         * encoder has something to go by. False when the encoder's packets don't belong with the
         * recording's or a join would be heard.
         */
        fun make(): Boolean {
            val parts = plan.parts.filterIsInstance<MadeSound>()
            val heard = plan.joins.map { Join(it) }
            val blocks = parts.flatMap { part ->
                (part.first - SoundPlan.BEFORE until part.end + SoundPlan.AFTER).map { index ->
                    index.takeIf { it in part.first until part.end }
                }
            }
            var fits = false
            val taken =
                object : EncodedSound {
                    private var late = 0

                    override fun started(format: MediaFormat, delay: Int) {
                        late = delay / SoundPlan.PACKET
                        fits =
                            delay % SoundPlan.PACKET == 0 && format.setup == recording.format.setup
                    }

                    override fun encoded(packet: Int, data: ByteBuffer) {
                        val index = blocks.getOrNull(packet - late) ?: return
                        made[index] =
                            ByteBuffer.allocateDirect(data.remaining()).put(data).also { it.flip() }
                    }
                }
            recording.seek(microseconds(start))
            SoundDecoder(recording, recording.format).use { decoder ->
                SoundEncoder(context, rate, channels, taken).use { encoder ->
                    for (part in parts) {
                        var at = plan.frame(part.first - SoundPlan.BEFORE)
                        sound(decoder, at, plan.frame(part.end + SoundPlan.AFTER)) { samples ->
                            heard.forEach { it.want(at, samples) }
                            at += samples.remaining() / decoder.frameBytes
                            encoder.write(samples)
                        }
                    }
                    encoder.finish()
                }
            }
            if (!fits) {
                Log.i(TAG, "New packets don't fit this recording's")
                return false
            }
            return SoundDecoder(Written(), recording.format).use { decoder ->
                heard.all { it.isRight(decoder) }
            }
        }

        /** The edit's sound from frame [from] to [to], with silence before and after all of it. */
        private fun sound(
            decoder: SoundDecoder,
            from: Long,
            to: Long,
            take: (ByteBuffer) -> Unit,
        ) {
            silence(min(0, to) - from, take)
            var at = 0L
            for (piece in plan.pieces) {
                val until = at + piece.length
                if (until > from && at < to) {
                    val part = if (piece.speed == 1.0) piece.between(from - at, to - at) else piece
                    SoundPiece(part, decoder, take).write()
                }
                at = until
            }
            silence(to - max(at, from), take)
        }

        private fun silence(frames: Long, take: (ByteBuffer) -> Unit) {
            if (frames > 0) take(ByteBuffer.allocateDirect(frames.toInt() * channels * 2))
        }

        private fun SoundRange.between(from: Long, to: Long): SoundRange {
            val skipped = max(0, from)
            val left = max(0, length - to)
            return copy(
                first = first + skipped,
                end = end - left,
                length = (length - skipped - left).toInt(),
                cutBefore = cutBefore && skipped == 0L,
                cutAfter = cutAfter && left == 0L,
            )
        }

        /** Where packets from one side blend into those from the other. */
        private inner class Join(private val index: Int) {
            private val from = plan.frame(index - 1)
            private val wanted = ShortArray(3 * SoundPlan.PACKET * channels)

            fun want(at: Long, samples: ByteBuffer) = put(wanted, at, samples)

            fun isRight(decoder: SoundDecoder): Boolean {
                val heard = ShortArray(wanted.size)
                var at = from
                decoder.read(from, plan.frame(index + 2)) { samples ->
                    put(heard, at, samples)
                    at += samples.remaining() / decoder.frameBytes
                }
                return SoundPlan.soundsAlike(wanted, heard).also {
                    if (!it) Log.w(TAG, "The sound doesn't join at frame ${plan.frame(index)}")
                }
            }

            private fun put(into: ShortArray, at: Long, samples: ByteBuffer) {
                val sound = samples.duplicate().order(ByteOrder.nativeOrder()).asShortBuffer()
                val first = (at - from) * channels
                val skipped = max(0, -first)
                val count = min(sound.remaining() - skipped, into.size - max(0, first))
                if (count <= 0) return
                sound.position(skipped.toInt())
                sound.get(into, max(0, first).toInt(), count.toInt())
            }
        }

        /** The edit's packets as they will be written. */
        private inner class Written : Packets {
            private var index = 0

            override val timeUs: Long
                get() = microseconds(plan.frame(index))

            override val ended: Boolean
                get() = index >= plan.parts.last().end

            override fun read(into: ByteBuffer): Int {
                val data = packet(index)
                val size = data.remaining()
                into.put(data)
                return size
            }

            override fun advance() {
                index++
            }

            override fun seek(timeUs: Long) {
                index =
                    Math.floorDiv(frame(timeUs) - plan.origin, SoundPlan.PACKET.toLong())
                        .toInt()
                        .coerceAtLeast(0)
            }
        }
    }

    /** What a decoder has to know. Some files add that there is nothing more to know. */
    private val MediaFormat.setup: List<Byte>?
        get() =
            getByteBuffer("csd-0")?.duplicate()?.let { data ->
                data.rewind()
                val bytes = List(data.remaining()) { data.get() }
                if (bytes.takeLast(NOTHING_MORE.size) == NOTHING_MORE)
                    bytes.dropLast(NOTHING_MORE.size)
                else bytes
            }

    private companion object {
        const val TAG = "ExportSound"
        val NOTHING_MORE = listOf(0x56, 0xE5, 0x00).map { it.toByte() }
    }
}
