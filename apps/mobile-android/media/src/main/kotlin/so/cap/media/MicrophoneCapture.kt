package so.cap.media

import android.media.AudioFormat
import android.media.AudioManager
import android.media.AudioRecord
import android.media.AudioRecordingConfiguration
import android.media.AudioTimestamp
import android.media.MediaRecorder
import android.os.Process
import java.util.concurrent.TimeUnit
import java.util.concurrent.locks.ReentrantLock
import kotlin.concurrent.thread
import kotlin.concurrent.withLock
import kotlin.math.max

object AudioSource {
    const val SAMPLE_RATE = AudioEncoder.SAMPLE_RATE
}

enum class MicrophoneSignal {
    LIVE,
    SILENCED,
    LOST,
}

class MicrophoneCapture
internal constructor(
    private val onAudio: (pcm: ByteArray, timeUs: Long) -> Unit,
    private val onSignal: (MicrophoneSignal) -> Unit,
    private val source: (rate: Int, mask: Int, bufferBytes: Int) -> AudioRecord?,
) {
    constructor(onAudio: (pcm: ByteArray, timeUs: Long) -> Unit) : this(onAudio, {}, ::microphone)

    constructor(
        onAudio: (pcm: ByteArray, timeUs: Long) -> Unit,
        onSignal: (MicrophoneSignal) -> Unit,
    ) : this(onAudio, onSignal, ::microphone)

    private val lock = ReentrantLock()
    private val changed = lock.newCondition()
    private var record: AudioRecord? = null
    private var reader: Thread? = null
    @Volatile private var running = false

    private val interruptions =
        object : AudioManager.AudioRecordingCallback() {
            override fun onRecordingConfigChanged(configs: List<AudioRecordingConfiguration>) {
                val session = lock.withLock { record?.audioSessionId } ?: return
                val own = configs.firstOrNull { it.clientAudioSessionId == session } ?: return
                onSignal(
                    if (own.isClientSilenced) MicrophoneSignal.SILENCED else MicrophoneSignal.LIVE
                )
            }
        }

    @Synchronized
    fun start(): Boolean {
        if (reader != null) return true
        val opened = openRunning() ?: return false
        running = true
        lock.withLock { record = opened }
        reader = thread(name = "so.cap.media.MicrophoneCapture") { capture(opened) }
        return true
    }

    @Synchronized
    fun stop() {
        val thread = reader ?: return
        lock.withLock {
            running = false
            try {
                record?.stop()
            } catch (_: IllegalStateException) {}
            changed.signalAll()
        }
        thread.join()
        reader = null
    }

    // Another app or a call can kill the input for good. The recording outlives that: the timeline
    // fills the gap with silence and sound carries on as soon as the input can be opened again.
    private fun capture(first: AudioRecord) {
        Process.setThreadPriority(Process.THREAD_PRIORITY_AUDIO)
        var current: AudioRecord? = first
        while (current != null) {
            current.registerAudioRecordingCallback(Runnable::run, interruptions)
            read(current)
            current.unregisterAudioRecordingCallback(interruptions)
            lock.withLock { record = null }
            current.release()
            if (!running) return
            onSignal(MicrophoneSignal.LOST)
            current = reopen()
            if (current != null) onSignal(MicrophoneSignal.LIVE)
        }
    }

    private fun reopen(): AudioRecord? {
        while (true) {
            lock.withLock {
                if (running) changed.await(REOPEN_MILLIS, TimeUnit.MILLISECONDS)
                if (!running) return null
            }
            val opened = openRunning() ?: continue
            lock.withLock {
                if (running) {
                    record = opened
                    return opened
                }
            }
            opened.release()
            return null
        }
    }

    private fun openRunning(): AudioRecord? {
        val opened = open() ?: return null
        val started =
            try {
                opened.startRecording()
                opened.recordingState == AudioRecord.RECORDSTATE_RECORDING
            } catch (_: IllegalStateException) {
                false
            } catch (_: SecurityException) {
                false
            }
        if (started) return opened
        opened.release()
        return null
    }

    private fun open(): AudioRecord? {
        for ((rate, mask) in FORMATS) {
            val minimum = AudioRecord.getMinBufferSize(rate, mask, AudioFormat.ENCODING_PCM_16BIT)
            if (minimum <= 0) continue
            val candidate =
                try {
                    source(rate, mask, max(minimum, rate / 2)) ?: return null
                } catch (_: IllegalArgumentException) {
                    continue
                } catch (_: UnsupportedOperationException) {
                    continue
                }
            if (candidate.state == AudioRecord.STATE_INITIALIZED) return candidate
            candidate.release()
        }
        return null
    }

    private fun read(record: AudioRecord) {
        val rate = record.sampleRate
        val channels = record.channelCount
        val converter = PcmConverter(rate, channels)
        val frameBytes = channels * AudioEncoder.BYTES_PER_FRAME
        val buffer = ByteArray(rate / BUFFERS_PER_SECOND * frameBytes)
        val anchor = AudioTimestamp()
        var position = 0L
        while (running) {
            val read = record.read(buffer, 0, buffer.size)
            if (read < frameBytes) return
            val frames = read / frameBytes
            val anchored =
                record.getTimestamp(anchor, AudioTimestamp.TIMEBASE_BOOTTIME) == AudioRecord.SUCCESS
            val timeNs =
                if (anchored) audioTimeNs(position, anchor.framePosition, anchor.nanoTime, rate)
                else audioTimeNs(0, frames.toLong(), CaptureClock.nowNs(), rate)
            position += frames
            val pcm = converter.convert(buffer, frames)
            if (pcm.isNotEmpty()) onAudio(pcm, timeNs / 1_000)
        }
    }

    private companion object {
        const val BUFFERS_PER_SECOND = 50
        const val REOPEN_MILLIS = 1_000L
        val FORMATS =
            listOf(
                48_000 to AudioFormat.CHANNEL_IN_MONO,
                44_100 to AudioFormat.CHANNEL_IN_MONO,
                48_000 to AudioFormat.CHANNEL_IN_STEREO,
                44_100 to AudioFormat.CHANNEL_IN_STEREO,
            )
    }
}

private fun microphone(rate: Int, mask: Int, bufferBytes: Int): AudioRecord? =
    try {
        AudioRecord(
            MediaRecorder.AudioSource.MIC,
            rate,
            mask,
            AudioFormat.ENCODING_PCM_16BIT,
            bufferBytes,
        )
    } catch (_: SecurityException) {
        null
    }

internal fun audioTimeNs(frame: Long, anchorFrame: Long, anchorNs: Long, sampleRate: Int): Long =
    anchorNs + (frame - anchorFrame) * 1_000_000_000 / sampleRate

internal class PcmConverter(private val sampleRate: Int, private val channels: Int) {
    private var previous = 0
    private var consumed = 0L
    private var produced = 0L

    fun convert(pcm: ByteArray, frames: Int): ByteArray {
        if (sampleRate == AudioEncoder.SAMPLE_RATE && channels == 1) {
            return pcm.copyOf(frames * AudioEncoder.BYTES_PER_FRAME)
        }
        val mono =
            IntArray(frames) { frame ->
                var sum = 0
                for (channel in 0 until channels) {
                    val at = (frame * channels + channel) * AudioEncoder.BYTES_PER_FRAME
                    sum += (pcm[at].toInt() and 0xFF) or (pcm[at + 1].toInt() shl 8)
                }
                sum / channels
            }
        val converted = if (sampleRate == AudioEncoder.SAMPLE_RATE) mono else resample(mono)
        val out = ByteArray(converted.size * AudioEncoder.BYTES_PER_FRAME)
        for ((index, value) in converted.withIndex()) {
            out[index * 2] = value.toByte()
            out[index * 2 + 1] = (value shr 8).toByte()
        }
        return out
    }

    private fun resample(mono: IntArray): IntArray {
        val newest = consumed + mono.size - 1
        val sample = { index: Long ->
            if (index < consumed) previous else mono[(index - consumed).toInt()]
        }
        val out = ArrayList<Int>(mono.size * AudioEncoder.SAMPLE_RATE / sampleRate + 2)
        while (true) {
            val position = produced * sampleRate
            val index = position / AudioEncoder.SAMPLE_RATE
            if (index + 1 > newest) break
            val fraction = position % AudioEncoder.SAMPLE_RATE
            val from = sample(index)
            out += from + ((sample(index + 1) - from) * fraction / AudioEncoder.SAMPLE_RATE).toInt()
            produced += 1
        }
        if (mono.isNotEmpty()) previous = mono.last()
        consumed += mono.size
        return out.toIntArray()
    }
}
