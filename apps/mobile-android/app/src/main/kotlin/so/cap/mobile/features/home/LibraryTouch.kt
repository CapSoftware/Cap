package so.cap.mobile.features.home

import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.calculateZoom
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.input.pointer.AwaitPointerEventScope
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.PointerInputChange
import androidx.compose.ui.input.pointer.PointerInputScope
import androidx.compose.ui.input.pointer.positionChangedIgnoreConsumed

internal interface LibraryTouch {
    fun hold(position: Offset): Boolean

    fun drag(position: Offset, distance: Float)

    fun release()

    fun pinch(zoom: Float)

    fun pinchEnd()
}

private enum class Begins {
    HOLD,
    PINCH,
    SCROLL,
    TAP,
}

// The hold and the pinch are watched before the list and the pictures see the touch, so that a
// hold which has begun is never also a tap or a scroll.
internal suspend fun PointerInputScope.detectLibraryTouch(touch: LibraryTouch) {
    awaitEachGesture {
        val down = awaitFirstDown(requireUnconsumed = false, pass = PointerEventPass.Initial)
        val begins =
            withTimeoutOrNull(viewConfiguration.longPressTimeoutMillis) { firstMove(down) }
                ?: Begins.HOLD
        when (begins) {
            Begins.HOLD -> if (touch.hold(down.position)) followHold(down, touch)
            Begins.PINCH -> followPinch(touch)
            Begins.SCROLL -> if (secondFingerArrives()) followPinch(touch)
            Begins.TAP -> {}
        }
    }
}

private suspend fun AwaitPointerEventScope.firstMove(down: PointerInputChange): Begins {
    while (true) {
        val event = awaitPointerEvent(PointerEventPass.Final)
        if (event.changes.count { it.pressed } > 1) return Begins.PINCH
        val change = event.changes.firstOrNull { it.id == down.id }
        if (change == null || !change.pressed) return Begins.TAP
        val moved = (change.position - down.position).getDistance()
        val taken = change.isConsumed && change.positionChangedIgnoreConsumed()
        if (taken || moved > viewConfiguration.touchSlop) return Begins.SCROLL
    }
}

private suspend fun AwaitPointerEventScope.secondFingerArrives(): Boolean {
    while (true) {
        val pressed = awaitPointerEvent(PointerEventPass.Initial).changes.count { it.pressed }
        if (pressed != 1) return pressed > 1
    }
}

private suspend fun AwaitPointerEventScope.followHold(
    down: PointerInputChange,
    touch: LibraryTouch,
) {
    try {
        while (true) {
            val event = awaitPointerEvent(PointerEventPass.Initial)
            event.changes.forEach { it.consume() }
            val change = event.changes.firstOrNull { it.id == down.id }
            if (change == null || !change.pressed) break
            touch.drag(change.position, (change.position - down.position).getDistance())
        }
    } finally {
        touch.release()
    }
}

private suspend fun AwaitPointerEventScope.followPinch(touch: LibraryTouch) {
    var zoom = 1f
    try {
        do {
            val event = awaitPointerEvent(PointerEventPass.Initial)
            if (event.changes.count { it.pressed } > 1) {
                zoom *= event.calculateZoom()
                touch.pinch(zoom)
            }
            event.changes.forEach { it.consume() }
        } while (event.changes.any { it.pressed })
    } finally {
        touch.pinchEnd()
    }
}
