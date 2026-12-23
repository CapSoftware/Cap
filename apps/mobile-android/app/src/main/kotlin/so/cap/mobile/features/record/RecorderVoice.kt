package so.cap.mobile.features.record

import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.setValue
import so.cap.kit.VoiceLevel
import so.cap.kit.VoiceTrail

/**
 * The last second or so of the real microphone. Nothing is drawn, or redrawn, while it is quiet.
 */
@Stable
internal class RecorderVoice {
    private val trail = VoiceTrail(SAMPLES)
    private var version by mutableIntStateOf(0)

    fun heard(pcm: ByteArray) = heard(VoiceLevel.of(pcm))

    fun heard(level: Float) {
        val wasStill = trail.isStill
        trail.push(level)
        if (!wasStill || !trail.isStill) version++
    }

    fun silence() {
        trail.clear()
        version++
    }

    fun trailWhileDrawing(): VoiceTrail {
        version
        return trail
    }

    private companion object {
        const val SAMPLES = 64
    }
}
