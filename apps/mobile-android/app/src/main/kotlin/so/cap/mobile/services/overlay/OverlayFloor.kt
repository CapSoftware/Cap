package so.cap.mobile.services.overlay

import androidx.compose.runtime.Composable
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.layout.positionOnScreen
import androidx.lifecycle.compose.LifecycleStartEffect
import kotlin.math.roundToInt
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow

/** Where Cap's own buttons begin while Cap is in front, so nothing that floats covers them. */
internal object OverlayFloor {
    private val current = MutableStateFlow<Int?>(null)
    val top: StateFlow<Int?> = current.asStateFlow()

    fun set(top: Int?) {
        current.value = top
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
