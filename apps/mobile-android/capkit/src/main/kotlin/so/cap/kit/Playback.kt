package so.cap.kit

import kotlin.math.abs
import kotlin.math.max
import kotlin.math.min
import kotlin.math.pow

object PlaybackSpeeds {
    const val HELD = 2f
    private const val HELD_WHEN_ALREADY_FAST = 3f

    fun next(current: Float): Float =
        CapViewer.PLAYBACK_SPEEDS.firstOrNull { it > current + 0.001f }
            ?: CapViewer.PLAYBACK_SPEEDS.first()

    fun whileHeld(current: Float): Float = if (current < HELD) HELD else HELD_WHEN_ALREADY_FAST
}

class SkipTaps(private val windowMillis: Long = 700) {
    private var last = Long.MIN_VALUE
    private var forward = true

    var total = 0
        private set

    fun isActive(now: Long): Boolean = total > 0 && now - last <= windowMillis

    fun tap(forward: Boolean, now: Long): Double {
        if (!isActive(now) || forward != this.forward) total = 0
        this.forward = forward
        last = now
        total += STEP
        return if (forward) STEP.toDouble() else -STEP.toDouble()
    }

    companion object {
        const val STEP = 10
    }
}

/**
 * Keeps one seek in flight. A decoder that gets a new target on every touch event never finishes a
 * frame, so the picture freezes while the finger moves. Only the newest waiting target is kept.
 */
class SeekQueue {
    private var inFlight = false
    private var waiting: Double? = null

    fun request(target: Double): Double? {
        if (inFlight) {
            waiting = target
            return null
        }
        inFlight = true
        return target
    }

    fun landed(): Double? {
        val next = waiting
        waiting = null
        inFlight = next != null
        return next
    }

    fun clear() {
        inFlight = false
        waiting = null
    }
}

object Scrub {
    private const val WHOLE_VIDEO = 60.0

    fun span(duration: Double): Double =
        if (duration <= WHOLE_VIDEO) duration else WHOLE_VIDEO * (duration / WHOLE_VIDEO).pow(0.6)

    fun target(start: Double, dragged: Float, width: Float, duration: Double): Double {
        if (width <= 0f || duration <= 0) return start
        return (start + dragged / width * span(duration)).coerceIn(0.0, duration)
    }

    fun lift(distance: Float, reach: Float): Float {
        if (reach <= 0f) return 0f
        val near = (1f - abs(distance) / reach).coerceIn(0f, 1f)
        return near * near * (3f - 2f * near)
    }
}

object ResumePoint {
    private const val EARLIEST = 5.0
    private const val SHORTEST = 20.0

    fun of(position: Double, duration: Double?): Double? {
        if (!position.isFinite() || position < EARLIEST) return null
        if (duration == null || !duration.isFinite()) return position
        if (duration < SHORTEST) return null
        val tail = max(5.0, duration * 0.05)
        return position.takeIf { it < duration - tail }
    }
}

data class PictureZoom(val scale: Float = 1f, val x: Float = 0f, val y: Float = 0f) {
    val isZoomed: Boolean
        get() = scale > 1.01f

    fun pinched(
        factor: Float,
        centroidX: Float,
        centroidY: Float,
        panX: Float,
        panY: Float,
        frame: PictureFrame,
    ): PictureZoom {
        val next = (scale * factor).coerceIn(MIN, MAX)
        val applied = next / scale
        return PictureZoom(
                next,
                centroidX - (centroidX - x) * applied + panX,
                centroidY - (centroidY - y) * applied + panY,
            )
            .within(frame)
    }

    fun within(frame: PictureFrame): PictureZoom {
        val limitX = max(0f, (frame.pictureWidth * scale - frame.width) / 2f)
        val spareY = frame.spare(scale)
        val lowest = if (frame.isPage) -spareY else -spareY / 2f
        return copy(x = x.coerceIn(-limitX, limitX), y = y.coerceIn(lowest, lowest + spareY))
    }

    fun settled(frame: PictureFrame): PictureZoom {
        val fill = frame.fill
        return when {
            scale < 1f + (min(fill, 1.3f) - 1f) * 0.4f || scale < 1.06f -> whole(frame)
            abs(scale - fill) < fill * 0.12f -> copy(scale = fill).within(frame)
            else -> within(frame)
        }
    }

    /** At its own size again, with the same part of a page at the top. */
    fun whole(frame: PictureFrame): PictureZoom =
        if (frame.isPage) PictureZoom(y = y / scale).within(frame) else PictureZoom()

    companion object {
        const val MIN = 0.85f
        const val MAX = 4f
    }
}

/**
 * The room a picture has. A page is as wide as its room and runs on below it, so it is placed from
 * its top, [inset] below the top of the room, and runs under that as it moves up. Any other picture
 * is shown whole and placed from the middle.
 */
data class PictureFrame(
    val width: Float,
    val height: Float,
    val aspect: Float,
    val isPage: Boolean = false,
    val inset: Float = 0f,
) {
    private val wide = !isPage && width > height * aspect

    val anchor: Float
        get() = if (isPage) inset else height / 2f

    val pictureWidth: Float
        get() = if (wide) height * aspect else width

    val pictureHeight: Float
        get() = if (wide) height else width / aspect

    val fill: Float
        get() =
            if (pictureWidth <= 0f || pictureHeight <= 0f) 1f
            else max(width / pictureWidth, height / pictureHeight).coerceIn(1f, PictureZoom.MAX)

    /** How far the picture can move from one end to the other. */
    fun spare(scale: Float): Float =
        max(0f, pictureHeight * scale - height + if (isPage) inset else 0f)

    companion object {
        /** Thinner than any phone's screen, so it can only be read from the top down. */
        fun isPage(aspect: Float): Boolean = aspect < 0.4f
    }
}
