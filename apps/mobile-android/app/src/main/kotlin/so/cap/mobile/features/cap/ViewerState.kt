package so.cap.mobile.features.cap

import androidx.compose.animation.core.animate
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.input.nestedscroll.NestedScrollConnection
import androidx.compose.ui.input.nestedscroll.NestedScrollSource
import androidx.compose.ui.unit.Velocity
import androidx.navigationevent.DirectNavigationEventInput
import androidx.navigationevent.NavigationEvent
import androidx.navigationevent.NavigationEventDispatcher
import androidx.navigationevent.compose.LocalNavigationEventDispatcherOwner
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch
import so.cap.kit.PictureZoom
import so.cap.mobile.designsystem.CapMotion

/** How far the video has shrunk when its timeline has faded out. */
internal const val TIMELINE_GONE = 0.25f

@Stable
internal class ViewerState(private val scope: CoroutineScope) {
    var range = 0f

    // 0 with the whole video open, 1 once it is the strip above the conversation.
    var shrunk by mutableFloatStateOf(0f)
        private set

    var isFull by mutableStateOf(false)
        private set

    var fullness by mutableFloatStateOf(0f)
        private set

    var zoom by mutableStateOf(PictureZoom())
        private set

    var controlsAlpha by mutableFloatStateOf(0f)

    val isOpen: Boolean by derivedStateOf { shrunk == 0f }
    val isStrip: Boolean by derivedStateOf { shrunk > 0.5f }
    val showsStrip: Boolean by derivedStateOf { shrunk > 0f && !isFull }
    val showsTimeline: Boolean by derivedStateOf { shrunk < TIMELINE_GONE || isFull }
    val isSettled: Boolean by derivedStateOf { fullness == if (isFull) 1f else 0f }

    private var leftOpen = true
    private var shrinking: Job? = null
    private var filling: Job? = null
    private var zooming: Job? = null

    fun shrink() = settle(1f)

    fun expand() = settle(0f)

    fun drag(distance: Float): Float {
        if (range <= 0f) return 0f
        shrinking?.cancel()
        val before = shrunk
        if (before == 0f) leftOpen = true else if (before == 1f) leftOpen = false
        shrunk = (before + distance / range).coerceIn(0f, 1f)
        return (shrunk - before) * range
    }

    fun release(velocity: Float) {
        val target =
            when {
                velocity > FLING -> 1f
                velocity < -FLING -> 0f
                shrunk > 0.5f -> 1f
                else -> 0f
            }
        settle(target, velocity)
    }

    /**
     * A screen reader or a mouse wheel scrolls like a finger but never lets go with a fling. Its
     * steps can be too short to pass halfway, so any step carries the video the way it was going.
     */
    fun rest(moved: Boolean) {
        if (shrunk <= 0f || shrunk >= 1f || shrinking?.isActive == true) return
        if (moved || leftOpen) shrink() else expand()
    }

    private fun settle(target: Float, velocity: Float = 0f) {
        shrinking?.cancel()
        if (shrunk == target || range <= 0f) return
        shrinking = scope.launch {
            animate(shrunk, target, velocity / range, CapMotion.smooth(0.001f)) { value, _ ->
                shrunk = value.coerceIn(0f, 1f)
            }
        }
    }

    fun fill(full: Boolean, animated: Boolean) {
        if (isFull == full) return
        isFull = full
        zoom = PictureZoom()
        filling?.cancel()
        val target = if (full) 1f else 0f
        if (!animated) {
            fullness = target
            return
        }
        filling = scope.launch {
            animate(fullness, target, animationSpec = CapMotion.smooth(0.001f)) { value, _ ->
                fullness = value.coerceIn(0f, 1f)
            }
        }
    }

    fun zoomTo(value: PictureZoom) {
        zooming?.cancel()
        zoom = value
    }

    fun settleZoom(target: PictureZoom) {
        zooming?.cancel()
        val from = zoom
        zooming = scope.launch {
            animate(0f, 1f, animationSpec = CapMotion.smooth(0.001f)) { part, _ ->
                zoom =
                    PictureZoom(
                        from.scale + (target.scale - from.scale) * part,
                        from.x + (target.x - from.x) * part,
                        from.y + (target.y - from.y) * part,
                    )
            }
        }
    }

    val scrolling =
        object : NestedScrollConnection {
            override fun onPreScroll(available: Offset, source: NestedScrollSource): Offset =
                if (available.y < 0f) Offset(0f, -drag(-available.y)) else Offset.Zero

            override fun onPostScroll(
                consumed: Offset,
                available: Offset,
                source: NestedScrollSource,
            ): Offset = if (available.y > 0f) Offset(0f, -drag(-available.y)) else Offset.Zero

            override suspend fun onPostFling(consumed: Velocity, available: Velocity): Velocity {
                if (shrunk > 0f && shrunk < 1f) release(-available.y)
                return Velocity.Zero
            }
        }

    private companion object {
        const val FLING = 400f
    }
}

@Composable
internal fun rememberViewerState(): ViewerState {
    val scope = rememberCoroutineScope()
    return remember(scope) { ViewerState(scope) }
}

/** Pulling the video down is the same gesture as the system's back, so the same motion answers. */
internal class PullBack {
    val input = DirectNavigationEventInput()
    var isPulling = false
        private set

    fun begin(at: Offset) {
        isPulling = true
        input.backStarted(event(at, 0f))
    }

    fun move(at: Offset, progress: Float) {
        if (isPulling) input.backProgressed(event(at, progress.coerceIn(0f, 1f)))
    }

    fun end(leaves: Boolean) {
        if (!isPulling) return
        isPulling = false
        if (leaves) input.backCompleted() else input.backCancelled()
    }

    private fun event(at: Offset, progress: Float) =
        NavigationEvent(NavigationEvent.EDGE_NONE, progress, at.x, at.y)
}

@Composable
internal fun rememberPullBack(): PullBack {
    val pull = remember { PullBack() }
    val dispatcher: NavigationEventDispatcher? =
        LocalNavigationEventDispatcherOwner.current?.navigationEventDispatcher
    DisposableEffect(dispatcher) {
        dispatcher?.addInput(pull.input)
        onDispose { dispatcher?.removeInput(pull.input) }
    }
    return pull
}
