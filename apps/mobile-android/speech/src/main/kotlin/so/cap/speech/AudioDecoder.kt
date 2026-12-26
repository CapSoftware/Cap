package so.cap.speech

import android.media.AudioFormat
import android.media.MediaCodec
import android.media.MediaExtractor
import android.media.MediaFormat
import java.nio.ByteOrder
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.withContext
import so.cap.kit.Pcm
import so.cap.kit.Resampler

class NoAudioTrackException : Exception("The file has no audio track")

object AudioDecoder {
    private const val TIMEOUT_US = 10_000L

    suspend fun decode(path: String): FloatArray =
        withContext(Dispatchers.IO) {
            val extractor = MediaExtractor()
            var codec: MediaCodec? = null
            try {
                extractor.setDataSource(path)
                val track =
                    (0 until extractor.trackCount).firstOrNull {
                        extractor
                            .getTrackFormat(it)
                            .getString(MediaFormat.KEY_MIME)
                            ?.startsWith("audio/") == true
                    } ?: throw NoAudioTrackException()
                extractor.selectTrack(track)
                val format = extractor.getTrackFormat(track)
                val decoder =
                    MediaCodec.createDecoderByType(format.getString(MediaFormat.KEY_MIME)!!)
                codec = decoder
                decoder.configure(format, null, null, 0)
                decoder.start()
                var channels = format.getInteger(MediaFormat.KEY_CHANNEL_COUNT)
                var resampler =
                    Resampler(format.getInteger(MediaFormat.KEY_SAMPLE_RATE), Pcm.SPEECH_RATE)
                val output =
                    FloatCollector(
                        if (format.containsKey(MediaFormat.KEY_DURATION))
                            (format.getLong(MediaFormat.KEY_DURATION) * Pcm.SPEECH_RATE / 1_000_000)
                                .toInt() + Pcm.SPEECH_RATE
                        else Pcm.SPEECH_RATE * 60
                    )
                val info = MediaCodec.BufferInfo()
                var inputDone = false
                var outputDone = false
                var shorts = ShortArray(0)
                while (!outputDone) {
                    ensureActive()
                    if (!inputDone) {
                        val index = decoder.dequeueInputBuffer(TIMEOUT_US)
                        if (index >= 0) {
                            val buffer = decoder.getInputBuffer(index)!!
                            val size = extractor.readSampleData(buffer, 0)
                            if (size < 0) {
                                decoder.queueInputBuffer(
                                    index,
                                    0,
                                    0,
                                    0,
                                    MediaCodec.BUFFER_FLAG_END_OF_STREAM,
                                )
                                inputDone = true
                            } else {
                                decoder.queueInputBuffer(index, 0, size, extractor.sampleTime, 0)
                                extractor.advance()
                            }
                        }
                    }
                    val index = decoder.dequeueOutputBuffer(info, TIMEOUT_US)
                    when {
                        index == MediaCodec.INFO_OUTPUT_FORMAT_CHANGED -> {
                            val changed = decoder.outputFormat
                            val encoding =
                                if (changed.containsKey(MediaFormat.KEY_PCM_ENCODING))
                                    changed.getInteger(MediaFormat.KEY_PCM_ENCODING)
                                else AudioFormat.ENCODING_PCM_16BIT
                            if (encoding != AudioFormat.ENCODING_PCM_16BIT) {
                                throw IllegalStateException("Unsupported PCM encoding $encoding")
                            }
                            channels = changed.getInteger(MediaFormat.KEY_CHANNEL_COUNT)
                            resampler =
                                Resampler(
                                    changed.getInteger(MediaFormat.KEY_SAMPLE_RATE),
                                    Pcm.SPEECH_RATE,
                                )
                        }
                        index >= 0 -> {
                            val buffer = decoder.getOutputBuffer(index)!!
                            buffer.position(info.offset)
                            buffer.limit(info.offset + info.size)
                            val count = info.size / 2
                            if (shorts.size < count) shorts = ShortArray(count)
                            buffer
                                .order(ByteOrder.nativeOrder())
                                .asShortBuffer()
                                .get(shorts, 0, count)
                            decoder.releaseOutputBuffer(index, false)
                            output.add(resampler.process(Pcm.mono(shorts, count, channels)))
                            if (info.flags and MediaCodec.BUFFER_FLAG_END_OF_STREAM != 0)
                                outputDone = true
                        }
                    }
                }
                output.add(resampler.finish())
                output.toArray()
            } finally {
                runCatching { codec?.stop() }
                codec?.release()
                extractor.release()
            }
        }

    private class FloatCollector(capacity: Int) {
        private var samples = FloatArray(capacity)
        private var size = 0

        fun add(chunk: FloatArray) {
            if (size + chunk.size > samples.size) {
                samples = samples.copyOf(maxOf(samples.size * 2, size + chunk.size))
            }
            chunk.copyInto(samples, size)
            size += chunk.size
        }

        fun toArray(): FloatArray = samples.copyOf(size)
    }
}
