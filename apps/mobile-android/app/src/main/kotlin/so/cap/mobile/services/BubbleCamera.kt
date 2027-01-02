package so.cap.mobile.services

import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import so.cap.media.CameraCapture.Facing

/**
 * Which camera is in the bubble. The home screen, the recording overlay and Studio all open this
 * one, so what someone sees before recording is what gets recorded. It starts at the front each
 * time Cap does.
 */
object BubbleCamera {
    private val chosen = MutableStateFlow(Facing.FRONT)

    val facing: StateFlow<Facing> = chosen.asStateFlow()

    fun flip() {
        chosen.value = if (chosen.value == Facing.FRONT) Facing.BACK else Facing.FRONT
    }
}
