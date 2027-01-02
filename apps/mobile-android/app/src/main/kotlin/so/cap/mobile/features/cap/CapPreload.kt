package so.cap.mobile.features.cap

import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.runtime.Composable
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.Modifier
import androidx.compose.ui.input.pointer.PointerEventTimeoutCancellationException
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.input.pointer.positionChange

val LocalCapPreload = staticCompositionLocalOf<(String) -> Unit> { {} }

/**
 * Starts loading the Cap while the finger is still on it, so the video is ready when the page
 * opens. Waits just long enough to tell a press from the start of a scroll, and takes nothing from
 * the click handler it sits beside.
 */
@Composable
fun Modifier.preloadsCap(id: String): Modifier {
    val preload = LocalCapPreload.current
    return pointerInput(id, preload) {
        awaitEachGesture {
            val down = awaitFirstDown(requireUnconsumed = false)
            var travelled = 0f
            try {
                withTimeout(PRESS_MILLIS) {
                    while (true) {
                        val change = awaitPointerEvent().changes.first()
                        travelled += change.positionChange().getDistance()
                        if (!change.pressed || travelled > viewConfiguration.touchSlop / 2) break
                    }
                }
                if (!currentEvent.changes.first { it.id == down.id }.pressed) preload(id)
            } catch (_: PointerEventTimeoutCancellationException) {
                preload(id)
            }
        }
    }
}

private const val PRESS_MILLIS = 40L
