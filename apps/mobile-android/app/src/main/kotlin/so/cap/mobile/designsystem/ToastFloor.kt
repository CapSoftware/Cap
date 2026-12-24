package so.cap.mobile.designsystem

import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.layout.positionInWindow
import androidx.compose.ui.unit.toSize

/**
 * What a toast stands on: the highest of the bars that are on screen, or an open sheet. With none
 * it stands on the keyboard or the gesture bar.
 */
@Stable
class ToastFloor {
    /**
     * For a screen whose free strip holds something, which can step aside while a toast is there.
     */
    var isTaken by mutableStateOf(false)
        internal set

    private val edges = mutableStateListOf<Edge>()

    internal fun add(edge: Edge) {
        edges += edge
    }

    internal fun remove(edge: Edge) {
        edges -= edge
    }

    internal fun highest(): Rect? = edges.mapNotNull { it.place() }.minByOrNull { it.top }

    internal class Edge(val place: () -> Rect?)
}

val LocalToastFloor = staticCompositionLocalOf<ToastFloor?> { null }

/** Toasts stand on this, within its width. For the bar at the bottom of a screen. */
@Composable
fun Modifier.toastsStandHere(): Modifier {
    var place by remember { mutableStateOf<Rect?>(null) }
    ToastEdge { place }
    return onGloballyPositioned { place = Rect(it.positionInWindow(), it.size.toSize()) }
}

@Composable
internal fun ToastEdge(place: () -> Rect?) {
    val floor = LocalToastFloor.current ?: return
    DisposableEffect(floor) {
        val edge = ToastFloor.Edge(place)
        floor.add(edge)
        onDispose { floor.remove(edge) }
    }
}
