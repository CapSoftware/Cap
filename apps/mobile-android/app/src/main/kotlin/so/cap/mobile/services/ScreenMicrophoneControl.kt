package so.cap.mobile.services

import so.cap.kit.MicrophoneLevel

internal class ScreenMicrophoneControl(val microphoneSource: Boolean) {
    @Volatile
    var on = microphoneSource
        private set

    @Volatile
    var level = 0f
        private set

    fun toggle() {
        if (microphoneSource) on = !on
    }

    fun process(pcm: ByteArray) {
        if (!microphoneSource) return
        level = MicrophoneLevel.of(pcm)
        if (!on) pcm.fill(0)
    }
}
