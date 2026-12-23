package so.cap.kit

import kotlin.math.log10
import kotlin.math.sqrt

object MicrophoneLevel {
    private const val QUIET_DB = -52.0
    private const val LOUD_DB = -12.0

    fun of(pcm: ByteArray): Float {
        val samples = pcm.size / 2
        if (samples == 0) return 0f
        var sum = 0.0
        for (index in 0 until samples) {
            val low = pcm[index * 2].toInt() and 0xff
            val sample = ((pcm[index * 2 + 1].toInt() shl 8) or low) / 32_768.0
            sum += sample * sample
        }
        val rms = sqrt(sum / samples)
        if (rms <= 0.0) return 0f
        return ((20 * log10(rms) - QUIET_DB) / (LOUD_DB - QUIET_DB)).coerceIn(0.0, 1.0).toFloat()
    }
}

class TalkingWhileMuted {
    private var said = false
    private var talked = 0L
    private var last = 0L

    fun heard(level: Float, muted: Boolean, nowMillis: Long): Boolean {
        val passed = (nowMillis - last).coerceIn(0, LONGEST_GAP)
        last = nowMillis
        if (said) return false
        if (!muted) {
            talked = 0
            return false
        }
        talked = if (level >= SPEECH) talked + passed else (talked - passed / 2).coerceAtLeast(0)
        if (talked < ENOUGH) return false
        said = true
        return true
    }

    private companion object {
        const val SPEECH = 0.45f
        const val ENOUGH = 700L
        const val LONGEST_GAP = 250L
    }
}
