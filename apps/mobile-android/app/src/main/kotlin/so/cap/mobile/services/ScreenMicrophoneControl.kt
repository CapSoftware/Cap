package so.cap.mobile.services

import so.cap.kit.SoundLevel
import so.cap.media.AudioSource

internal class ScreenMicrophoneControl(val microphoneSource: Boolean) {
    private val muted = SoundLevel(AudioSource.SAMPLE_RATE) { mutedLevel = it }

    @Volatile
    var on = microphoneSource
        private set

    @Volatile
    var mutedLevel = 0f
        private set

    fun toggle() {
        if (microphoneSource) on = !on
    }

    fun process(pcm: ByteArray) {
        if (!microphoneSource || on) return
        muted.add(pcm)
        pcm.fill(0)
    }
}
