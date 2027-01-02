package so.cap.mobile.services.overlay

import androidx.compose.runtime.Composable
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.layout.positionOnScreen
import androidx.compose.ui.platform.LocalView
import androidx.lifecycle.compose.LifecycleResumeEffect
import androidx.lifecycle.compose.LifecycleStartEffect
import kotlin.math.roundToInt
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import so.cap.kit.OverlayBounds

/** Where Cap's own buttons begin while Cap is in front, so nothing that floats covers them. */
internal object OverlayFloor {
    private val current = MutableStateFlow<Int?>(null)
    val top: StateFlow<Int?> = current.asStateFlow()

    private val waiting = MutableStateFlow<OverlayBounds?>(null)

    /** Where the camera waits while Cap's own recording screen is in front. */
    val room: StateFlow<OverlayBounds?> = waiting.asStateFlow()

    fun set(top: Int?) {
        current.value = top
    }

    fun leave(room: OverlayBounds?) {
        waiting.value = room
    }
}

/**
 * Leaves [room], measured from this window, for the floating camera while this is on screen, and
 * folds the floating controls away: the screen has its own. They come back as soon as another app
 * is opened; Android may take seconds to stop this one.
 */
@Composable
internal fun LeaveRoomForOverlay(room: Rect?) {
    val view = LocalView.current
    LifecycleResumeEffect(room, view) {
        val origin = IntArray(2)
        view.getLocationOnScreen(origin)
        OverlayFloor.leave(
            room?.translate(origin[0].toFloat(), origin[1].toFloat())?.let {
                OverlayBounds(
                    it.left.roundToInt(),
                    it.top.roundToInt(),
                    it.right.roundToInt(),
                    it.bottom.roundToInt(),
                )
            }
        )
        onPauseOrDispose { OverlayFloor.leave(null) }
    }
}

/** Keeps the floating controls and the camera bubble above this while it is on screen. */
@Composable
internal fun Modifier.staysClearOfOverlay(): Modifier {
    val top = remember { mutableStateOf<Int?>(null) }
    LifecycleStartEffect(top.value) {
        OverlayFloor.set(top.value)
        onStopOrDispose { OverlayFloor.set(null) }
    }
    return onGloballyPositioned { top.value = it.positionOnScreen().y.roundToInt() }
}
