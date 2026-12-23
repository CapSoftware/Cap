package so.cap.mobile.features.cap

import android.os.SystemClock
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.calculateCentroid
import androidx.compose.foundation.gestures.calculateCentroidSize
import androidx.compose.foundation.gestures.calculatePan
import androidx.compose.foundation.gestures.calculateZoom
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.input.pointer.AwaitPointerEventScope
import androidx.compose.ui.input.pointer.PointerInputChange
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.input.pointer.util.VelocityTracker
import androidx.compose.ui.input.pointer.util.addPointerInputChange
import androidx.compose.ui.unit.dp
import kotlin.math.abs
import so.cap.kit.PictureFrame
import so.cap.kit.Scrub
import so.cap.kit.SkipTaps
import so.cap.mobile.designsystem.CapHaptics
import so.cap.mobile.designsystem.rememberCapHaptics

internal data class SkipFeedback(
    val forward: Boolean,
    val seconds: Int,
    val at: Offset,
    val id: Long,
)

internal class StageTouch {
    var skip: SkipFeedback? by mutableStateOf(null)
    val taps = SkipTaps()
}

private enum class Touch {
    Tap,
    Hold,
    Sideways,
    Up,
    Down,
    Pinch,
    Lost,
}

@Composable
internal fun Modifier.stageGestures(
    player: CapPlayer?,
    viewer: ViewerState,
    touch: StageTouch,
    pull: PullBack,
    aspect: () -> Float,
    canPull: Boolean,
    onTap: () -> Unit,
): Modifier {
    val haptics = rememberCapHaptics()
    val tapped by rememberUpdatedState(onTap)
    val pullable by rememberUpdatedState(canPull)
    val ratio by rememberUpdatedState(aspect)
    val gestures = remember(player, viewer) { StageGestures(player, viewer, touch, pull, haptics) }
    return pointerInput(gestures) {
        awaitEachGesture {
            with(gestures) { handle(ratio(), pullable, tapped) }
        }
    }
}

private class StageGestures(
    private val player: CapPlayer?,
    private val viewer: ViewerState,
    private val touch: StageTouch,
    private val pull: PullBack,
    private val haptics: CapHaptics,
) {
    private var lastTap = 0L
    private var lastTapAt = Offset.Zero

    suspend fun AwaitPointerEventScope.handle(aspect: Float, canPull: Boolean, onTap: () -> Unit) {
        val down = awaitFirstDown()
        if (viewer.showsStrip) {
            dragStrip(down)
            return
        }
        when (classify(down)) {
            Touch.Tap -> tap(down, onTap)
            Touch.Hold -> hold()
            Touch.Sideways -> if (viewer.zoom.isZoomed) pinch(aspect) else scrub(down)
            Touch.Pinch -> pinch(aspect)
            Touch.Down ->
                when {
                    viewer.zoom.isZoomed -> pinch(aspect)
                    viewer.isFull -> leaveFull(down)
                    canPull -> pullAway(down)
                    else -> ignore()
                }
            Touch.Up ->
                when {
                    viewer.zoom.isZoomed -> pinch(aspect)
                    !viewer.isFull && player != null -> enterFull(down)
                    else -> ignore()
                }
            Touch.Lost -> {}
        }
    }

    private suspend fun AwaitPointerEventScope.classify(down: PointerInputChange): Touch {
        val slop = viewConfiguration.touchSlop
        var moved = Offset.Zero
        return withTimeoutOrNull(viewConfiguration.longPressTimeoutMillis) {
            var result: Touch? = null
            while (result == null) {
                val event = awaitPointerEvent()
                val change = event.changes.firstOrNull { it.id == down.id }
                moved = change?.position?.minus(down.position) ?: moved
                result =
                    when {
                        event.changes.count { it.pressed } > 1 -> Touch.Pinch
                        change == null || change.isConsumed -> Touch.Lost
                        !change.pressed -> {
                            change.consume()
                            Touch.Tap
                        }
                        abs(moved.x) > slop && abs(moved.x) > abs(moved.y) -> Touch.Sideways
                        abs(moved.y) > slop -> if (moved.y > 0f) Touch.Down else Touch.Up
                        else -> null
                    }
            }
            result
        } ?: Touch.Hold
    }

    // The first tap answers at once. Waiting to see whether a second one follows would make every
    // tap feel late, so a second tap undoes the first and skips instead.
    private fun AwaitPointerEventScope.tap(down: PointerInputChange, onTap: () -> Unit) {
        val now = SystemClock.uptimeMillis()
        val near = (down.position - lastTapAt).getDistance() < 120.dp.toPx()
        val again = now - lastTap < viewConfiguration.doubleTapTimeoutMillis && near
        lastTap = now
        lastTapAt = down.position
        val third = size.width / 3f
        val side = down.position.x < third || down.position.x > size.width - third
        if (player == null || player.hasEnded || !side || !(again || touch.taps.isActive(now))) {
            onTap()
            return
        }
        val forward = down.position.x > size.width / 2f
        player.skip(touch.taps.tap(forward, now))
        player.controls.hide()
        haptics.detent()
        touch.skip = SkipFeedback(forward, touch.taps.total, down.position, now)
    }

    private suspend fun AwaitPointerEventScope.hold() {
        val holding = player?.hold() == true
        if (holding) haptics.start()
        try {
            ignore()
        } finally {
            if (holding) {
                player.letGo()
                haptics.stop()
            }
        }
    }

    private suspend fun AwaitPointerEventScope.ignore() {
        while (true) {
            val event = awaitPointerEvent()
            event.changes.forEach { it.consume() }
            if (event.changes.none { it.pressed }) return
        }
    }

    private suspend fun AwaitPointerEventScope.scrub(down: PointerInputChange) {
        val total = player?.duration
        if (player == null || total == null || !player.beginScrub()) {
            ignore()
            return
        }
        haptics.tick()
        val start = player.currentTime
        var origin: Float? = null
        var finished = false
        try {
            drag(down) { change ->
                val from = origin ?: change.position.x.also { origin = it }
                player.updateScrub(
                    Scrub.target(start, change.position.x - from, size.width.toFloat(), total)
                )
            }
            finished = true
        } finally {
            player.endScrub(cancelled = !finished)
        }
    }

    private suspend fun AwaitPointerEventScope.pullAway(down: PointerInputChange) {
        val reach = 320.dp.toPx()
        var ready = false
        var progress = 0f
        var velocity = 0f
        var finished = false
        pull.begin(down.position)
        try {
            velocity =
                drag(down) { change ->
                    progress = ((change.position.y - down.position.y) / reach).coerceIn(0f, 1f)
                    pull.move(change.position, progress)
                    val passed = progress > LEAVE_AT
                    if (passed != ready) {
                        ready = passed
                        haptics.detent()
                    }
                }
            finished = true
        } finally {
            val flung = velocity > 900.dp.toPx() && progress > 0.05f
            pull.end(leaves = finished && velocity > -300.dp.toPx() && (ready || flung))
        }
    }

    private suspend fun AwaitPointerEventScope.leaveFull(down: PointerInputChange) {
        var distance = 0f
        val velocity = drag(down) { distance = it.position.y - down.position.y }
        if (distance > 72.dp.toPx() || velocity > 600.dp.toPx()) {
            haptics.detent()
            player?.isFullscreen = false
        }
    }

    private suspend fun AwaitPointerEventScope.enterFull(down: PointerInputChange) {
        var entered = false
        drag(down) { change ->
            if (!entered && down.position.y - change.position.y > 40.dp.toPx()) {
                entered = true
                haptics.detent()
                player?.isFullscreen = true
            }
        }
    }

    private suspend fun AwaitPointerEventScope.dragStrip(down: PointerInputChange) {
        val slop = viewConfiguration.touchSlop
        var moved = false
        val velocity =
            drag(down) { change ->
                if (abs(change.position.y - down.position.y) > slop) moved = true
            }
        if (!moved || velocity >= 0f) viewer.expand()
    }

    private suspend fun AwaitPointerEventScope.pinch(aspect: Float) {
        val frame = PictureFrame(size.width.toFloat(), size.height.toFloat(), aspect)
        while (true) {
            val event = awaitPointerEvent()
            if (event.changes.none { it.pressed }) break
            val zooms = event.changes.count { it.pressed && it.previousPressed } > 1
            if (zooms || viewer.zoom.isZoomed) {
                val pan = event.calculatePan()
                val middle = event.calculateCentroid(useCurrent = false)
                val factor =
                    if (zooms && event.calculateCentroidSize() > 0f) event.calculateZoom() else 1f
                if (middle != Offset.Unspecified) {
                    viewer.zoomTo(
                        viewer.zoom.pinched(
                            factor,
                            middle.x - size.width / 2f,
                            middle.y - size.height / 2f,
                            pan.x,
                            pan.y,
                            frame,
                        )
                    )
                }
            }
            event.changes.forEach { it.consume() }
        }
        val target = viewer.zoom.settled(frame)
        if (target != viewer.zoom) haptics.detent()
        viewer.settleZoom(target)
    }

    private suspend fun AwaitPointerEventScope.drag(
        down: PointerInputChange,
        onMove: (PointerInputChange) -> Unit,
    ): Float {
        val tracker = VelocityTracker()
        tracker.addPointerInputChange(down)
        while (true) {
            val event = awaitPointerEvent()
            val change = event.changes.firstOrNull { it.id == down.id } ?: break
            tracker.addPointerInputChange(change)
            event.changes.forEach { it.consume() }
            if (!change.pressed) break
            onMove(change)
        }
        return tracker.calculateVelocity().y
    }

    private companion object {
        const val LEAVE_AT = 0.35f
    }
}
