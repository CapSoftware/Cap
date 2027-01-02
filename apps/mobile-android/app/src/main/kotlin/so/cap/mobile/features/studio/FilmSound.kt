package so.cap.mobile.features.studio

import android.media.AudioFormat
import android.media.MediaCodec
import android.media.MediaExtractor
import android.media.MediaFormat
import android.os.SystemClock
import android.util.Log
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import java.io.File
import java.io.IOException
import java.nio.ByteOrder
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import so.cap.kit.AudioPeaks

/** The waveform under the film. It grows in while the sound is read, then comes from [store]. */
class FilmSound(private val source: VideoSource, private val store: File, scope: CoroutineScope) {
    constructor(
        source: File,
        store: File,
        scope: CoroutineScope,
    ) : this(source.asVideoSource(), store, scope)

    /** Null until something is known, and for a recording without sound. */
    var peaks: AudioPeaks? by mutableStateOf(null)
        private set

    init {
        scope.launch {
            val kept = withContext(Dispatchers.IO) { read() }
            if (kept != null) {
                peaks = kept.takeIf { it.levels.isNotEmpty() }
                return@launch
            }
            val started = SystemClock.elapsedRealtime()
            val found =
                withContext(Dispatchers.Default) {
                    try {
                        decode { part -> withContext(Dispatchers.Main) { peaks = part } }
                    } catch (_: IOException) {
                        null
                    } catch (_: IllegalStateException) {
                        null
                    } catch (_: IllegalArgumentException) {
                        null
                    }
                } ?: return@launch
            peaks = found.takeIf { it.levels.isNotEmpty() }
            Log.d(TAG, "sound after ${SystemClock.elapsedRealtime() - started} ms")
            withContext(Dispatchers.IO) { write(found) }
        }
    }

    private fun read(): AudioPeaks? =
        try {
            if (store.isFile) AudioPeaks(store.readBytes()) else null
        } catch (_: IOException) {
            null
        }

    private fun write(found: AudioPeaks) {
        try {
            val next = File(store.path + ".next")
            next.writeBytes(found.levels)
            next.renameTo(store)
        } catch (failure: IOException) {
            Log.w(TAG, "The waveform wasn't kept", failure)
        }
    }

    private suspend fun decode(report: suspend (AudioPeaks) -> Unit): AudioPeaks {
        val extractor = MediaExtractor()
        var decoder: MediaCodec? = null
        try {
            source(extractor)
            val track =
                (0 until extractor.trackCount).firstOrNull {
                    extractor
                        .getTrackFormat(it)
                        .getString(MediaFormat.KEY_MIME)
                        ?.startsWith("audio/") == true
                } ?: return AudioPeaks(ByteArray(0))
            extractor.selectTrack(track)
            val format = extractor.getTrackFormat(track)
            val codec =
                MediaCodec.createDecoderByType(checkNotNull(format.getString(MediaFormat.KEY_MIME)))
            decoder = codec
            codec.configure(format, null, null, 0)
            codec.start()
            var builder = builder(format)
            var samples = ShortArray(0)
            var sent = false
            var reported = SystemClock.elapsedRealtime()
            val info = MediaCodec.BufferInfo()
            while (true) {
                currentCoroutineContext().ensureActive()
                if (!sent) {
                    val input = codec.dequeueInputBuffer(0)
                    if (input >= 0) {
                        val buffer = checkNotNull(codec.getInputBuffer(input))
                        val size = extractor.readSampleData(buffer, 0)
                        sent = size < 0
                        codec.queueInputBuffer(
                            input,
                            0,
                            maxOf(size, 0),
                            maxOf(extractor.sampleTime, 0),
                            if (sent) MediaCodec.BUFFER_FLAG_END_OF_STREAM else 0,
                        )
                        extractor.advance()
                    }
                }
                val output = codec.dequeueOutputBuffer(info, WAIT_MICROS)
                if (output == MediaCodec.INFO_OUTPUT_FORMAT_CHANGED) {
                    builder = builder(codec.outputFormat)
                }
                if (output < 0) continue
                val count = info.size / 2
                if (count > 0) {
                    if (samples.size < count) samples = ShortArray(count)
                    val buffer = checkNotNull(codec.getOutputBuffer(output))
                    buffer.position(info.offset)
                    buffer.order(ByteOrder.nativeOrder()).asShortBuffer().get(samples, 0, count)
                    builder.add(samples, count)
                }
                codec.releaseOutputBuffer(output, false)
                if (info.flags and MediaCodec.BUFFER_FLAG_END_OF_STREAM != 0) break
                if (SystemClock.elapsedRealtime() - reported > REPORT_MILLIS) {
                    report(builder.build())
                    reported = SystemClock.elapsedRealtime()
                }
            }
            return builder.build()
        } finally {
            decoder?.release()
            extractor.release()
        }
    }

    private fun builder(format: MediaFormat): AudioPeaks.Builder {
        val encoding =
            if (format.containsKey(MediaFormat.KEY_PCM_ENCODING))
                format.getInteger(MediaFormat.KEY_PCM_ENCODING)
            else AudioFormat.ENCODING_PCM_16BIT
        check(encoding == AudioFormat.ENCODING_PCM_16BIT) { "Unsupported sound $encoding" }
        return AudioPeaks.Builder(
            format.getInteger(MediaFormat.KEY_SAMPLE_RATE),
            format.getInteger(MediaFormat.KEY_CHANNEL_COUNT),
        )
    }

    private companion object {
        const val TAG = "FilmSound"
        const val WAIT_MICROS = 5_000L
        const val REPORT_MILLIS = 250L
    }
}
