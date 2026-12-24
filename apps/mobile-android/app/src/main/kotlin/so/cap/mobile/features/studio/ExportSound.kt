package so.cap.mobile.features.studio

import android.content.Context
import android.content.pm.PackageManager
import android.media.AudioFormat
import android.media.MediaCodec
import android.media.MediaCodecInfo
import android.media.MediaFormat
import android.os.Build
import androidx.annotation.OptIn
import androidx.media3.common.C
import androidx.media3.common.audio.AudioProcessor
import androidx.media3.common.audio.SonicAudioProcessor
import androidx.media3.common.util.UnstableApi
import java.io.Closeable
import java.io.File
import java.nio.ByteBuffer
import java.nio.ByteOrder
import kotlin.math.abs
import kotlin.math.roundToLong
import so.cap.kit.EditRange
import so.cap.kit.EditTimeline

/** Writes the edit's sound to [out], or does nothing for a recording without any. */
internal fun writeSound(context: Context, recording: File, timeline: EditTimeline, out: Mp4Output) {
    val reader = TrackReader.open(recording, "audio/") ?: return
    reader.use {
        if (timeline.isUnchanged) copySound(reader, out)
        else
            SoundDecoder(reader).use { decoder ->
                val total = (timeline.outputDuration * decoder.rate).roundToLong()
                SoundEncoder(context, decoder.rate, decoder.channels, total, out).use { encoder ->
                    for (piece in soundPieces(timeline, decoder.rate)) {
                        SoundPiece(piece, decoder, encoder).write()
                    }
                    encoder.finish()
                }
            }
    }
}

private fun copySound(reader: TrackReader, out: Mp4Output) {
    out.startSound(reader.format)
    val buffer = ByteBuffer.allocateDirect(MAXIMUM_PACKET)
    val startUs = reader.timeUs
    var lastUs = startUs
    while (!reader.ended) {
        buffer.clear()
        buffer.limit(reader.read(buffer).coerceAtLeast(0))
        lastUs = reader.timeUs
        out.sound(buffer, lastUs)
        reader.advance()
    }
    // The last packet can be shorter than the others.
    val wholeUs =
        lastUs + PACKET * 1_000_000L / reader.format.getInteger(MediaFormat.KEY_SAMPLE_RATE)
    val saidUs = startUs + reader.format.getLong(MediaFormat.KEY_DURATION)
    out.endSound(if (saidUs > lastUs) minOf(wholeUs, saidUs) else wholeUs)
}

/** A clip's sound in frames: [first] until [end] of the recording fill [length] frames. */
internal data class SoundRange(
    val first: Long,
    val end: Long,
    val length: Int,
    val speed: Double,
    /** Whether the sound before and after this piece belongs to another moment. */
    val cutBefore: Boolean,
    val cutAfter: Boolean,
)

/** Every piece ends where the picture of its clip ends, so rounding never adds up over cuts. */
internal fun soundPieces(timeline: EditTimeline, rate: Int): List<SoundRange> {
    val clips = timeline.clips
    val starts = timeline.outputStarts + timeline.outputDuration
    fun joins(a: EditRange?, b: EditRange?) =
        a != null && b != null && a.speed == b.speed && abs(b.start - a.end) < 1e-9
    return clips.mapIndexed { index, clip ->
        val before = clips.getOrNull(index - 1)
        val after = clips.getOrNull(index + 1)
        SoundRange(
            first = (clip.start * rate).roundToLong(),
            end = (clip.end * rate).roundToLong(),
            length =
                ((starts[index + 1] * rate).roundToLong() - (starts[index] * rate).roundToLong())
                    .toInt(),
            speed = clip.speed,
            cutBefore = before != null && !joins(before, clip),
            cutAfter = after != null && !joins(clip, after),
        )
    }
}

/** Sends one clip to the encoder: its own frames, at its speed, with the cuts' clicks taken off. */
@OptIn(UnstableApi::class)
private class SoundPiece(
    private val range: SoundRange,
    private val decoder: SoundDecoder,
    private val encoder: SoundEncoder,
) {
    private val fade = decoder.rate * FADE_MILLIS / 1_000
    private var written = 0

    fun write() {
        if (range.speed == 1.0) {
            decoder.read(range.first, range.end, ::send)
        } else {
            val stretch = SonicAudioProcessor()
            stretch.setSpeed(range.speed.toFloat())
            stretch.configure(
                AudioProcessor.AudioFormat(decoder.rate, decoder.channels, C.ENCODING_PCM_16BIT)
            )
            stretch.flush(AudioProcessor.StreamMetadata.DEFAULT)
            decoder.read(range.first, range.end) { samples ->
                stretch.queueInput(samples)
                send(stretch.output)
            }
            stretch.queueEndOfStream()
            while (!stretch.isEnded) send(stretch.output)
        }
        val missing = range.length - written
        if (missing > 0)
            send(
                ByteBuffer.allocateDirect(missing * decoder.frameBytes)
                    .order(ByteOrder.nativeOrder())
            )
    }

    private fun send(samples: ByteBuffer) {
        val frames = minOf(samples.remaining() / decoder.frameBytes, range.length - written)
        if (frames <= 0) return
        val piece = samples.slice().order(ByteOrder.nativeOrder())
        piece.limit(frames * decoder.frameBytes)
        val nearCut =
            range.cutBefore && written < fade ||
                range.cutAfter && written + frames > range.length - fade
        encoder.write(if (nearCut) faded(piece, frames) else piece)
        written += frames
    }

    /** A decoder's own buffers can't be written to. */
    private fun faded(sound: ByteBuffer, frames: Int): ByteBuffer {
        val piece = ByteBuffer.allocateDirect(sound.remaining()).order(ByteOrder.nativeOrder())
        piece.put(sound).flip()
        for (frame in 0 until frames) {
            val at = written + frame
            var level = 1f
            if (range.cutBefore) level = minOf(level, (at + 1f) / fade)
            if (range.cutAfter) level = minOf(level, (range.length - at).toFloat() / fade)
            if (level >= 1f) continue
            for (channel in 0 until decoder.channels) {
                val offset = frame * decoder.frameBytes + channel * 2
                piece.putShort(offset, (piece.getShort(offset) * level).toInt().toShort())
            }
        }
        return piece
    }
}

/** Decodes stretches of a track to the exact frame. */
private class SoundDecoder(private val reader: TrackReader) : Closeable {
    val rate = reader.format.getInteger(MediaFormat.KEY_SAMPLE_RATE)
    val channels = reader.format.getInteger(MediaFormat.KEY_CHANNEL_COUNT)
    val frameBytes = 2 * channels

    private val codec: MediaCodec
    private val info = MediaCodec.BufferInfo()
    private var fed = false
    private var ended = false

    /** The frame the next decoded sample belongs to, or -1 when the decoder has just moved. */
    private var position = -1L
    private var held = -1
    private var heldData: ByteBuffer? = null

    init {
        val mime = checkNotNull(reader.format.getString(MediaFormat.KEY_MIME))
        codec = MediaCodec.createDecoderByType(mime)
        try {
            codec.configure(reader.format, null, null, 0)
            codec.start()
        } catch (error: RuntimeException) {
            codec.release()
            throw error
        }
    }

    /**
     * Hands over the frames [first] until [end], and silence where the recording has none. A
     * microphone can stop a moment before the screen does.
     */
    fun read(first: Long, end: Long, take: (ByteBuffer) -> Unit) {
        var next = first
        if (first - position !in 0..rate / 2 || position < 0) moveTo(first)
        while (next < end) {
            val data = heldData ?: decode() ?: break
            val from = position
            val to = from + data.remaining() / frameBytes
            if (from > next) {
                val gap = minOf(from, end) - next
                silence(gap, take)
                next += gap
                if (next >= end) return
            }
            if (to > next) {
                val piece = data.duplicate().order(ByteOrder.nativeOrder())
                piece.position(data.position() + ((next - from) * frameBytes).toInt())
                val stop = minOf(to, end)
                piece.limit(piece.position() + ((stop - next) * frameBytes).toInt())
                take(piece.slice().order(ByteOrder.nativeOrder()))
                next = stop
            }
            if (to > end) return
            drop(to)
        }
        if (next < end) silence(end - next, take)
    }

    private fun silence(frames: Long, take: (ByteBuffer) -> Unit) {
        var left = frames
        while (left > 0) {
            val count = minOf(left, rate.toLong())
            take(
                ByteBuffer.allocateDirect((count * frameBytes).toInt())
                    .order(ByteOrder.nativeOrder())
            )
            left -= count
        }
    }

    private fun drop(next: Long) {
        codec.releaseOutputBuffer(held, false)
        heldData = null
        held = -1
        position = next
    }

    /** Starts a few packets early: a packet needs the one before it to decode exactly. */
    private fun moveTo(frame: Long) {
        if (position < 0 && frame < rate / 2) return
        if (heldData != null) drop(0)
        reader.seek((frame - HISTORY * PACKET).coerceAtLeast(0) * 1_000_000 / rate)
        codec.flush()
        fed = false
        ended = false
        position = -1
    }

    private fun decode(): ByteBuffer? {
        while (!ended) {
            if (!fed) feed()
            val index = codec.dequeueOutputBuffer(info, WAIT_US)
            if (index < 0) continue
            if (info.flags and MediaCodec.BUFFER_FLAG_END_OF_STREAM != 0) ended = true
            if (info.size == 0) {
                codec.releaseOutputBuffer(index, false)
                continue
            }
            val data = checkNotNull(codec.getOutputBuffer(index))
            data.position(info.offset).limit(info.offset + info.size)
            val stamped = Math.floorDiv(info.presentationTimeUs * rate + 500_000, 1_000_000L)
            if (position < 0 || stamped - position > PACKET || position - stamped > PACKET)
                position = stamped
            held = index
            heldData = data
            return data
        }
        return null
    }

    private fun feed() {
        while (true) {
            val index = codec.dequeueInputBuffer(0)
            if (index < 0) return
            if (reader.ended) {
                codec.queueInputBuffer(index, 0, 0, 0, MediaCodec.BUFFER_FLAG_END_OF_STREAM)
                fed = true
                return
            }
            val size = reader.read(checkNotNull(codec.getInputBuffer(index)))
            codec.queueInputBuffer(index, 0, size.coerceAtLeast(0), reader.timeUs, 0)
            reader.advance()
        }
    }

    override fun close() {
        try {
            codec.stop()
        } catch (_: IllegalStateException) {}
        codec.release()
    }

    private companion object {
        const val HISTORY = 3L
        const val WAIT_US = 5_000L
    }
}

/** Compresses [total] frames to AAC whose edit list hides exactly the encoder's own delay. */
private class SoundEncoder(
    private val context: Context,
    private val rate: Int,
    channels: Int,
    private val total: Long,
    private val out: Mp4Output,
) : Closeable {
    private val frameBytes = 2 * channels
    private val codec = MediaCodec.createEncoderByType(MediaFormat.MIMETYPE_AUDIO_AAC)
    private val info = MediaCodec.BufferInfo()
    private val block = ByteBuffer.allocateDirect(INPUT_PACKETS * PACKET * frameBytes)
    private var delay = 0
    private var fed = 0L
    private var packets = 0L

    init {
        val format =
            MediaFormat.createAudioFormat(MediaFormat.MIMETYPE_AUDIO_AAC, rate, channels).apply {
                setInteger(
                    MediaFormat.KEY_AAC_PROFILE,
                    MediaCodecInfo.CodecProfileLevel.AACObjectLC,
                )
                setInteger(MediaFormat.KEY_BIT_RATE, SOUND_BITRATE)
                setInteger(MediaFormat.KEY_PCM_ENCODING, AudioFormat.ENCODING_PCM_16BIT)
                setInteger(MediaFormat.KEY_MAX_INPUT_SIZE, block.capacity())
            }
        try {
            codec.configure(format, null, null, MediaCodec.CONFIGURE_FLAG_ENCODE)
            codec.start()
        } catch (error: RuntimeException) {
            codec.release()
            throw error
        }
    }

    private val needed: Long
        get() = (total + delay + PACKET - 1) / PACKET

    /** Gathers a third of a second first: an encoder spends more on being asked than on sound. */
    fun write(samples: ByteBuffer) {
        while (samples.hasRemaining()) {
            val part = samples.duplicate()
            part.limit(part.position() + minOf(samples.remaining(), block.remaining()))
            block.put(part)
            samples.position(part.limit())
            if (!block.hasRemaining()) send()
        }
    }

    private fun send() {
        block.flip()
        while (block.hasRemaining()) {
            val index = codec.dequeueInputBuffer(WAIT_US)
            if (index >= 0) {
                val input = checkNotNull(codec.getInputBuffer(index))
                val bytes = minOf(block.remaining(), input.remaining() / frameBytes * frameBytes)
                val part = block.duplicate()
                part.limit(part.position() + bytes)
                input.put(part)
                block.position(part.limit())
                codec.queueInputBuffer(index, 0, bytes, fed * 1_000_000 / rate, 0)
                fed += bytes / frameBytes
            }
            drain(0)
        }
        block.clear()
    }

    /** Silence pushes the last real frames out of the encoder; packets of only silence are left. */
    fun finish() {
        write(ByteBuffer.allocateDirect(TAIL_PACKETS * PACKET * frameBytes))
        send()
        while (true) {
            val index = codec.dequeueInputBuffer(WAIT_US)
            if (index >= 0) {
                val flag = MediaCodec.BUFFER_FLAG_END_OF_STREAM
                codec.queueInputBuffer(index, 0, 0, fed * 1_000_000 / rate, flag)
                break
            }
            drain(0)
        }
        while (!drain(WAIT_US)) {}
        out.endSound(total * 1_000_000 / rate)
    }

    private fun drain(waitUs: Long): Boolean {
        while (true) {
            val index = codec.dequeueOutputBuffer(info, waitUs)
            if (index == MediaCodec.INFO_OUTPUT_FORMAT_CHANGED) {
                delay = delay(codec.outputFormat)
                out.startSound(codec.outputFormat)
                continue
            }
            if (index < 0) return false
            if (info.size > 0 && info.flags and MediaCodec.BUFFER_FLAG_CODEC_CONFIG == 0) {
                if (packets < needed) {
                    val data = checkNotNull(codec.getOutputBuffer(index))
                    data.position(info.offset).limit(info.offset + info.size)
                    out.sound(data, (packets * PACKET - delay) * 1_000_000 / rate)
                }
                packets++
            }
            codec.releaseOutputBuffer(index, false)
            if (info.flags and MediaCodec.BUFFER_FLAG_END_OF_STREAM != 0) return true
        }
    }

    private fun delay(format: MediaFormat): Int {
        val reported =
            if (format.containsKey(ENCODER_DELAY)) format.getInteger(ENCODER_DELAY) else TRUE_DELAY
        return if (reported == MISREPORTED_DELAY && misreportsDelay(context)) TRUE_DELAY
        else reported
    }

    override fun close() {
        try {
            codec.stop()
        } catch (_: IllegalStateException) {}
        codec.release()
    }

    private companion object {
        /** MediaFormat names it from Android 11, but the encoder says it before that too. */
        const val ENCODER_DELAY = "encoder-delay"
        const val TAIL_PACKETS = 4
        const val INPUT_PACKETS = 16
        const val WAIT_US = 5_000L
        const val TRUE_DELAY = 2_048
        const val MISREPORTED_DELAY = 1_600
    }
}

private const val CODEC_MODULE = "com.google.android.media.swcodec"

internal fun misreportsDelay(name: String?, version: Long, apex: Boolean) =
    apex && name == CODEC_MODULE && version == 350820300L

/** One release of Android's own AAC encoder says 1600 frames and delays the sound by 2048. */
private fun misreportsDelay(context: Context): Boolean {
    if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) return false
    return try {
        val info =
            context.packageManager.getPackageInfo(
                CODEC_MODULE,
                PackageManager.PackageInfoFlags.of(PackageManager.MATCH_APEX.toLong()),
            )
        misreportsDelay(info.packageName, info.longVersionCode, info.isApex)
    } catch (_: PackageManager.NameNotFoundException) {
        false
    } catch (_: SecurityException) {
        false
    }
}

internal const val SOUND_BITRATE = 131_072
private const val PACKET = 1_024
private const val MAXIMUM_PACKET = 1 shl 16
private const val FADE_MILLIS = 4
