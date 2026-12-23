package so.cap.mobile.features.studio

import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.input.pointer.AwaitPointerEventScope
import androidx.compose.ui.input.pointer.PointerEvent
import androidx.compose.ui.input.pointer.PointerId
import androidx.compose.ui.input.pointer.PointerInputChange
import androidx.compose.ui.input.pointer.PointerInputScope
import androidx.compose.ui.input.pointer.util.VelocityTracker
import androidx.compose.ui.input.pointer.util.addPointerInputChange
import kotlin.math.abs
import so.cap.mobile.features.studio.TimelineView.Hit

private enum class Intent {
    TAP,
    DRAG,
    PINCH,
    NONE,
}

/**
 * Every touch on the timeline. A tap picks, a second tap cuts there, a drag moves the film or what
 * is picked, a hold lifts a clip or a block, two fingers zoom. Vertical drags are left alone for a
 * screen that scrolls.
 */
internal suspend fun PointerInputScope.timelineGestures(view: TimelineView) {
    var tappedAt = 0L
    var cut: Double? = null
    var tapped = Offset.Zero
    awaitEachGesture {
        val down = awaitFirstDown()
        val stopped = view.halt()
        val hit = view.hit(down.position)
        view.touched = true
        try {
            var intent =
                withTimeoutOrNull(viewConfiguration.longPressTimeoutMillis) {
                    intent(down, eager = view.holds(hit))
                }
            if (intent == null) {
                val held =
                    when (hit) {
                        is Hit.Clip -> view.lift(hit.index, down.position.x)
                        is Hit.Block -> view.hold(hit, down.position.x)
                        is Hit.Handle -> {
                            view.hold(hit, down.position.x)
                            true
                        }
                        else -> false
                    }
                if (held) {
                    follow(view, down.id)
                    return@awaitEachGesture
                }
                intent = intent(down, eager = false)
            }
            when (intent) {
                Intent.TAP -> {
                    val soon =
                        down.uptimeMillis - tappedAt < viewConfiguration.doubleTapTimeoutMillis
                    val near =
                        (down.position - tapped).getDistance() < viewConfiguration.touchSlop * 3
                    when {
                        stopped -> tappedAt = 0
                        soon && near && cut != null -> {
                            cut?.let(view::split)
                            tappedAt = 0
                        }
                        else -> {
                            cut = if (hit is Hit.Clip) view.cutAt(down.position.x) else null
                            view.tap(hit, down.position.x)
                            tappedAt = down.uptimeMillis
                            tapped = down.position
                        }
                    }
                }
                Intent.DRAG ->
                    if (view.holds(hit)) {
                        if (hit is Hit.Handle) view.hold(hit, down.position.x)
                        else if (hit is Hit.Block) view.hold(hit, down.position.x)
                        follow(view, down.id)
                    } else film(view, down.id)
                Intent.PINCH -> film(view, down.id)
                Intent.NONE -> Unit
            }
        } finally {
            view.letGo()
            view.touched = false
        }
    }
}

private suspend fun AwaitPointerEventScope.intent(
    down: PointerInputChange,
    eager: Boolean,
): Intent {
    val slop = viewConfiguration.touchSlop
    while (true) {
        val event = awaitPointerEvent()
        if (event.changes.count { it.pressed } > 1) return Intent.PINCH
        val change = event.changes.firstOrNull { it.id == down.id } ?: return Intent.NONE
        if (change.isConsumed) return Intent.NONE
        if (!change.pressed) {
            change.consume()
            return Intent.TAP
        }
        val across = abs(change.position.x - down.position.x)
        val along = abs(change.position.y - down.position.y)
        if (across > (if (eager) slop / 2 else slop) && across >= along) {
            change.consume()
            return Intent.DRAG
        }
        if (along > slop) return Intent.NONE
    }
}

/** Keeps what was grabbed under the finger until it lifts. */
private suspend fun AwaitPointerEventScope.follow(view: TimelineView, id: PointerId) {
    while (true) {
        val change = awaitPointerEvent().changes.firstOrNull { it.id == id } ?: return
        change.consume()
        if (!change.pressed) return
        view.drag(change.position.x)
    }
}

/** Moves the film with one finger and zooms it with two, in any order, until both are up. */
private suspend fun AwaitPointerEventScope.film(view: TimelineView, first: PointerId) {
    view.model.beginScrub()
    var id = first
    var event: PointerEvent = currentEvent
    while (true) {
        val pressed = event.changes.filter { it.pressed }
        if (pressed.size > 1) {
            event = pinch(view, pressed[0], pressed[1])
            id = event.changes.firstOrNull { it.pressed }?.id ?: break
            continue
        }
        val start = event.changes.firstOrNull { it.id == id } ?: break
        val from = view.time
        val tracker = VelocityTracker()
        tracker.addPointerInputChange(start)
        var lifted = false
        while (true) {
            event = awaitPointerEvent()
            if (event.changes.count { it.pressed } > 1) break
            val change = event.changes.firstOrNull { it.id == id }
            if (change == null || change.isConsumed) {
                lifted = true
                break
            }
            tracker.addPointerInputChange(change)
            change.consume()
            if (!change.pressed) {
                lifted = true
                break
            }
            view.pan(from, change.position.x - start.position.x)
        }
        if (lifted) {
            val most = viewConfiguration.maximumFlingVelocity
            view.fling(tracker.calculateVelocity().x.coerceIn(-most, most))
            return
        }
    }
    view.fling(0f)
}

private suspend fun AwaitPointerEventScope.pinch(
    view: TimelineView,
    first: PointerInputChange,
    second: PointerInputChange,
): PointerEvent {
    val spread = (first.position - second.position).getDistance().coerceAtLeast(1f)
    val middle = (first.position.x + second.position.x) / 2
    val scale = view.scale
    val onHand = abs(middle - view.centre) < HAND_REACH * view.density
    val anchor = if (onHand) view.time else view.timeAt(middle)
    while (true) {
        val event = awaitPointerEvent()
        val a = event.changes.firstOrNull { it.id == first.id }
        val b = event.changes.firstOrNull { it.id == second.id }
        if (a == null || b == null || !a.pressed || !b.pressed) return event
        a.consume()
        b.consume()
        val now = (a.position - b.position).getDistance().coerceAtLeast(1f)
        val at = if (onHand) view.centre.toFloat() else (a.position.x + b.position.x) / 2
        view.pinch(scale * now / spread, anchor, at)
        if (!onHand) view.model.scrub(view.time)
    }
}

/** Two fingers this close to the hand zoom around it, so the moment under it stays put. */
private const val HAND_REACH = 56f
