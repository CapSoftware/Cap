package so.cap.kit

import kotlin.math.log10
import kotlin.math.max
import kotlin.math.min
import kotlin.math.sqrt

class SoundLevel(
    sampleRate: Int,
    reportsPerSecond: Int = 30,
    private val report: (Float) -> Unit,
) {
    private val framesPerReport = max(1, sampleRate / reportsPerSecond)
    private var energy = 0.0
    private var frames = 0
    private var level = 0f

    fun add(pcm: ByteArray, bytes: Int = pcm.size) {
        var at = 0
        while (at + 1 < bytes) {
            val sample = (pcm[at].toInt() and 0xFF) or (pcm[at + 1].toInt() shl 8)
            energy += sample.toDouble() * sample
            frames += 1
            at += 2
            if (frames == framesPerReport) publish()
        }
    }

    private fun publish() {
        val loudness = scale(sqrt(energy / frames) / FULL_SCALE)
        level = max(loudness, level * RELEASE)
        if (level < FLOOR) level = 0f
        energy = 0.0
        frames = 0
        report(level)
    }

    companion object {
        private const val FULL_SCALE = 32_768.0
        private const val QUIETEST_DB = -55.0
        private const val LOUDEST_DB = -9.0
        private const val RELEASE = 0.82f
        private const val FLOOR = 0.01f

        fun scale(amplitude: Double): Float {
            if (amplitude <= 0.0) return 0f
            val db = 20 * log10(amplitude)
            return ((db - QUIETEST_DB) / (LOUDEST_DB - QUIETEST_DB)).coerceIn(0.0, 1.0).toFloat()
        }
    }
}

class TransferSpeed(private val windowNanos: Long = 10_000_000_000) {
    private class Busy(val nanos: Long, val bytes: Long, val endedAt: Long)

    private val history = ArrayDeque<Busy>()
    private var running = 0
    private var since = 0L
    private var moved = 0L

    fun started(nowNanos: Long) {
        if (running == 0) since = nowNanos
        running += 1
    }

    fun finished(bytes: Long, nowNanos: Long) {
        if (running == 0) return
        running -= 1
        moved += bytes
        history += Busy(nowNanos - since, moved, nowNanos)
        since = nowNanos
        moved = 0
        while (history.size > 1 && nowNanos - history.first().endedAt > windowNanos) {
            history.removeFirst()
        }
    }

    fun bytesPerSecond(): Long? {
        val nanos = history.sumOf { it.nanos }
        val bytes = history.sumOf { it.bytes }
        if (nanos <= 0 || bytes <= 0) return null
        return (bytes * 1e9 / nanos).toLong()
    }
}

data class RecordingTransfer(
    val uploadedBytes: Long = 0,
    val recordedBytes: Long = 0,
    val bytesPerSecond: Long? = null,
    val waitingForNetwork: Boolean = false,
) {
    val pendingBytes: Long
        get() = max(0, recordedBytes - uploadedBytes)

    val caughtUp: Boolean
        get() = recordedBytes > 0 && pendingBytes == 0L
}

// A Studio recording is written once as fragments and once more as the finished file, so it needs
// room for both until it is saved.
class RecordingSpace(private val nominalBitrate: Int, private val copies: Int) {
    private var recordedBytes = 0L
    private var recordedSeconds = 0.0

    fun recorded(bytes: Long, seconds: Double) {
        recordedBytes += bytes
        recordedSeconds += seconds
    }

    fun secondsLeft(freeBytes: Long): Long {
        val owed = recordedBytes * (copies - 1)
        val usable = freeBytes - RESERVE_BYTES - owed
        if (usable <= 0) return 0
        return min((usable / (bytesPerSecond() * copies)).toLong(), MAX_SECONDS)
    }

    private fun bytesPerSecond(): Double {
        val nominal = nominalBitrate / 8.0
        if (recordedSeconds < SETTLED_SECONDS) return nominal
        return max(recordedBytes / recordedSeconds, nominal / 4)
    }

    companion object {
        const val RESERVE_BYTES = 80L * 1024 * 1024
        const val MINIMUM_START_SECONDS = 20L
        const val LOW_SECONDS = 120L
        private const val SETTLED_SECONDS = 6.0
        private const val MAX_SECONDS = 99L * 3600
    }
}

class RecordedTime {
    private var startedNanos: Long? = null
    private var pausedNanos: Long? = null
    private var pausedFor = 0L

    fun start(nowNanos: Long) {
        if (startedNanos != null) return
        startedNanos = nowNanos
        if (pausedNanos != null) pausedNanos = nowNanos
    }

    fun pause(nowNanos: Long) {
        if (pausedNanos == null) pausedNanos = nowNanos
    }

    fun resume(nowNanos: Long) {
        val since = pausedNanos ?: return
        pausedNanos = null
        if (startedNanos != null) pausedFor += nowNanos - since
    }

    fun elapsedNanos(nowNanos: Long): Long {
        val started = startedNanos ?: return 0
        return max(0, (pausedNanos ?: nowNanos) - started - pausedFor)
    }
}
