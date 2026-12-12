package so.cap.mobile.services

internal class ScreenMicrophoneControl(private val microphoneSource: Boolean) {
    @Volatile
    var on = microphoneSource
        private set

    fun toggle() {
        if (microphoneSource) on = !on
    }

    fun process(pcm: ByteArray) {
        if (microphoneSource && !on) pcm.fill(0)
    }
}
