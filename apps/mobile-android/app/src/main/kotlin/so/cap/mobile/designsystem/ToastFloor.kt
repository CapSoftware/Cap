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

    /** A bar above [limit] is a page that fills the window; a sheet counts at any height. */
    internal fun highest(limit: Float): Rect? =
        edges
            .mapNotNull { edge -> edge.place()?.takeIf { edge.isSheet || it.top > limit } }
            .minByOrNull { it.top }

    internal class Edge(val isSheet: Boolean, val place: () -> Rect?)
}

val LocalToastFloor = staticCompositionLocalOf<ToastFloor?> { null }

/**
 * Toasts stand on this, within its width. For the bar at the bottom of a screen, or with [inside]
 * for a picture whose controls are beside it: they stand on its lower edge.
 */
@Composable
fun Modifier.toastsStandHere(inside: Boolean = false): Modifier {
    var place by remember { mutableStateOf<Rect?>(null) }
    ToastEdge(isSheet = false) { place }
    return onGloballyPositioned {
        val all = Rect(it.positionInWindow(), it.size.toSize())
        place = if (inside) all.copy(top = all.bottom) else all
    }
}

@Composable
internal fun ToastEdge(isSheet: Boolean, place: () -> Rect?) {
    val floor = LocalToastFloor.current ?: return
    DisposableEffect(floor) {
        val edge = ToastFloor.Edge(isSheet, place)
        floor.add(edge)
        onDispose { floor.remove(edge) }
    }
}
