package so.cap.media

import android.media.MediaCodec
import android.media.MediaCodecInfo.CodecProfileLevel
import android.media.MediaFormat
import android.os.Handler
import java.nio.ByteBuffer

internal class AudioEncoder(
    handler: Handler,
    private val onConfiguration: (ByteArray) -> Unit,
    private val onPacket: (data: ByteBuffer, time: Long) -> Unit,
    private val onEnd: () -> Unit,
    private val onError: (IllegalStateException) -> Unit,
) {
    private val codec = MediaCodec.createEncoderByType(MediaFormat.MIMETYPE_AUDIO_AAC)
    private val pending = ArrayDeque<ByteArray>()
    private val inputs = ArrayDeque<Int>()
    private var consumed = 0
    private var queuedFrames = 0L
    private var dropped = 0
    private var packets = 0L
    private var cutoff = Long.MAX_VALUE
    private var ending = false
    @Volatile private var released = false

    val codecName: String = codec.name

    init {
        val format =
            MediaFormat.createAudioFormat(MediaFormat.MIMETYPE_AUDIO_AAC, SAMPLE_RATE, CHANNELS)
                .apply {
                    setInteger(MediaFormat.KEY_AAC_PROFILE, CodecProfileLevel.AACObjectLC)
                    setInteger(MediaFormat.KEY_BIT_RATE, BITRATE)
                }
        codec.setCallback(callback(), handler)
        try {
            codec.configure(format, null, null, MediaCodec.CONFIGURE_FLAG_ENCODE)
            codec.start()
        } catch (error: RuntimeException) {
            codec.release()
            throw error
        }
    }

    fun encode(pcm: ByteArray) {
        pending.addLast(pcm)
        drain()
    }

    fun finish(cutoff: Long) {
        this.cutoff = cutoff
        ending = true
        drain()
    }

    fun release() {
        released = true
        codec.release()
    }

    private fun drain() {
        while (inputs.isNotEmpty()) {
            val time = queuedFrames * 1_000_000 / SAMPLE_RATE
            val chunk = pending.firstOrNull()
            if (chunk == null) {
                if (ending) {
                    ending = false
                    codec.queueInputBuffer(
                        inputs.removeFirst(),
                        0,
                        0,
                        time,
                        MediaCodec.BUFFER_FLAG_END_OF_STREAM,
                    )
                }
                return
            }
            val index = inputs.removeFirst()
            val buffer = codec.getInputBuffer(index) ?: continue
            val count =
                minOf(buffer.remaining(), chunk.size - consumed) / BYTES_PER_FRAME * BYTES_PER_FRAME
            buffer.put(chunk, consumed, count)
            codec.queueInputBuffer(index, 0, count, time, 0)
            queuedFrames += count / BYTES_PER_FRAME
            consumed += count
            if (chunk.size - consumed < BYTES_PER_FRAME) {
                pending.removeFirst()
                consumed = 0
            }
        }
    }

    private fun callback() =
        object : MediaCodec.Callback() {
            override fun onInputBufferAvailable(codec: MediaCodec, index: Int) {
                if (released) return
                inputs.addLast(index)
                try {
                    drain()
                } catch (error: IllegalStateException) {
                    onError(error)
                }
            }

            override fun onOutputBufferAvailable(
                codec: MediaCodec,
                index: Int,
                info: MediaCodec.BufferInfo,
            ) {
                if (released) return
                try {
                    val buffer = codec.getOutputBuffer(index)
                    if (
                        buffer != null &&
                            info.size > 0 &&
                            info.flags and MediaCodec.BUFFER_FLAG_CODEC_CONFIG == 0
                    ) {
                        if (dropped < PRIMING_PACKETS) {
                            dropped += 1
                        } else {
                            val time = packets * FRAMES_PER_PACKET
                            packets += 1
                            if (time < cutoff) {
                                buffer.position(info.offset).limit(info.offset + info.size)
                                onPacket(buffer, time)
                            }
                        }
                    }
                    if (released) return
                    codec.releaseOutputBuffer(index, false)
                    if (info.flags and MediaCodec.BUFFER_FLAG_END_OF_STREAM != 0) onEnd()
                } catch (error: IllegalStateException) {
                    onError(error)
                }
            }

            override fun onError(codec: MediaCodec, e: MediaCodec.CodecException) {
                if (!released) onError(e)
            }

            override fun onOutputFormatChanged(codec: MediaCodec, format: MediaFormat) {
                val configuration = format.getByteBuffer("csd-0") ?: return
                onConfiguration(
                    ByteArray(configuration.remaining()).also(configuration.duplicate()::get)
                )
            }
        }

    companion object {
        const val SAMPLE_RATE = 48_000
        const val CHANNELS = 1
        const val BITRATE = 96_000
        const val BYTES_PER_FRAME = 2
        const val FRAMES_PER_PACKET = 1024
        const val PRIMING_PACKETS = 2
        const val DELAY_FRAMES = (PRIMING_PACKETS + 2) * FRAMES_PER_PACKET
    }
}

internal class AudioTimeline(private val sampleRate: Int) {
    var end = 0L
        private set

    fun advance(frames: Long) {
        end += frames
    }

    fun silenceBefore(startUs: Long): Long? {
        val start = frames(startUs)
        return when {
            start > end + sampleRate / JITTER_DIVISOR -> start - end
            start < end - sampleRate / JITTER_DIVISOR -> null
            else -> 0
        }
    }

    fun silenceBehindVideo(videoEndUs: Long): Long {
        val videoEnd = frames(videoEndUs)
        return if (videoEnd - end > sampleRate * 3L / 2) videoEnd - sampleRate - end else 0
    }

    fun silenceUntil(timeUs: Long): Long = maxOf(0, frames(timeUs) - end)

    private fun frames(timeUs: Long) = Math.round(timeUs * sampleRate / 1_000_000.0)

    companion object {
        private const val JITTER_DIVISOR = 20

        fun bytesBefore(us: Long): Long =
            maxOf(0, us) * AudioEncoder.SAMPLE_RATE / 1_000_000 * AudioEncoder.BYTES_PER_FRAME
    }
}
