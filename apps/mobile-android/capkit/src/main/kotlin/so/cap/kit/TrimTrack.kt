package so.cap.kit

import kotlin.math.abs

enum class TrimEdge {
    START,
    END,
}

sealed interface TrimTouch {
    data object Scrub : TrimTouch

    data class Handle(val edge: TrimEdge) : TrimTouch
}

class TrimTrack(duration: Double, width: Double, val zoom: Zoom? = null) {
    data class Zoom(val time: Double, val position: Double)

    val duration: Double = larger(0.0, duration)
    val width: Double = larger(0.0, width)

    val pointsPerSecond: Double
        get() {
            if (!(duration > 0)) return 0.0
            return width / duration * (if (zoom == null) 1.0 else ZOOM_FACTOR)
        }

    fun position(time: Double): Double {
        if (zoom == null) return time * pointsPerSecond
        return zoom.position + (time - zoom.time) * pointsPerSecond
    }

    fun time(position: Double): Double {
        val scale = pointsPerSecond
        if (!(scale > 0)) return 0.0
        if (zoom == null) return position / scale
        return zoom.time + (position - zoom.position) / scale
    }

    fun edge(edge: TrimEdge, forFingerAt: Double): Double =
        if (edge == TrimEdge.START) forFingerAt + FINGER_INSET else forFingerAt - FINGER_INSET

    fun touch(
        from: Double,
        at: Double,
        clip: EditRange,
        earliestStart: Double,
        latestEnd: Double,
        playhead: Double?,
    ): TrimTouch {
        val start = position(clip.start)
        val end = position(clip.end)
        val leading = if (earliestStart <= 0) HANDLE_WIDTH else 0.0
        val trailing = if (latestEnd >= duration) HANDLE_WIDTH else 0.0
        val startFloor = smaller(position(earliestStart) - leading, start - HANDLE_WIDTH)
        val endCeiling = larger(position(latestEnd) + trailing, end + HANDLE_WIDTH)
        if (from >= startFloor && from <= start) return TrimTouch.Handle(TrimEdge.START)
        if (from <= endCeiling && from >= end) return TrimTouch.Handle(TrimEdge.END)
        var edge: TrimEdge? = null
        var distance = 0.0
        if (at >= startFloor && at <= start + GRAB_REACH) {
            edge = TrimEdge.START
            distance = abs(at - (start - FINGER_INSET))
        }
        if (at <= endCeiling && at >= end - GRAB_REACH) {
            val toEnd = abs(at - (end + FINGER_INSET))
            if (edge == null || toEnd < distance) {
                edge = TrimEdge.END
                distance = toEnd
            }
        }
        if (edge == null) return TrimTouch.Scrub
        if (playhead != null && larger(0.0, abs(at - playhead) - PLAYHEAD_WIDTH / 2) <= distance) {
            return TrimTouch.Scrub
        }
        return TrimTouch.Handle(edge)
    }

    fun playheadPosition(time: Double, clip: EditRange): Double {
        val half = PLAYHEAD_WIDTH / 2
        val low = position(clip.start) + half
        val high = position(clip.end) - half
        return if (low <= high) smaller(larger(position(time), low), high) else (low + high) / 2
    }

    companion object {
        const val HANDLE_WIDTH = 18.0
        const val GRAB_REACH = 50.0
        const val FINGER_INSET = 3.6
        const val PLAYHEAD_WIDTH = 4.0
        const val ZOOM_FACTOR = 5.0
        const val DRAG_THRESHOLD = 10.0
        const val HOLD_DELAY = 0.53
    }
}
