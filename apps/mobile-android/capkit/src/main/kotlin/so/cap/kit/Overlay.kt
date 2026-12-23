package so.cap.kit

import kotlin.math.abs
import kotlin.math.max
import kotlin.math.min
import kotlin.math.roundToInt

enum class OverlaySide {
    LEFT,
    RIGHT,
}

data class BubbleSpot(val side: OverlaySide, val along: Double, val size: Double) {
    fun held(): BubbleSpot =
        copy(along = along.coerceIn(0.0, 1.0), size = size.coerceIn(MIN_SIZE, MAX_SIZE))

    companion object {
        const val MIN_SIZE = 72.0
        const val MAX_SIZE = 220.0
        const val LARGE = 184.0
        val DEFAULT = BubbleSpot(OverlaySide.RIGHT, 1.0, 116.0)
    }
}

data class OverlayArea(
    val left: Int,
    val top: Int,
    val right: Int,
    val bottom: Int,
    val density: Double,
    val floor: Int = bottom,
) {
    val width: Int
        get() = right - left

    val height: Int
        get() = bottom - top
}

data class OverlayPlacement(val x: Int, val y: Int, val size: Int) {
    val bounds: OverlayBounds
        get() = OverlayBounds(x, y, x + size, y + size)
}

data class OverlayBounds(val left: Int, val top: Int, val right: Int, val bottom: Int) {
    fun touches(other: OverlayBounds, gap: Int): Boolean =
        left < other.right + gap &&
            right > other.left - gap &&
            top < other.bottom + gap &&
            bottom > other.top - gap

    fun around(other: OverlayBounds) =
        OverlayBounds(
            minOf(left, other.left),
            minOf(top, other.top),
            maxOf(right, other.right),
            maxOf(bottom, other.bottom),
        )
}

data class DockSpot(val side: OverlaySide, val along: Double) {
    fun held(): DockSpot = copy(along = along.coerceIn(0.0, 1.0))

    companion object {
        val DEFAULT = DockSpot(OverlaySide.RIGHT, 0.36)
    }
}

object Throwing {
    private const val GLIDE_SECONDS = 0.28

    fun landing(position: Double, velocity: Double): Double = position + velocity * GLIDE_SECONDS

    fun side(centre: Double, velocity: Double, area: OverlayArea): OverlaySide =
        if (landing(centre, velocity) < (area.left + area.right) / 2.0) OverlaySide.LEFT
        else OverlaySide.RIGHT
}

object DockLayout {
    const val MARGIN = 6.0
    const val GAP = 8.0

    fun place(
        spot: DockSpot,
        size: Int,
        area: OverlayArea,
        avoid: OverlayBounds? = null,
    ): OverlayPlacement {
        val margin = (MARGIN * area.density).roundToInt()
        val gap = (GAP * area.density).roundToInt()
        val x =
            if (spot.side == OverlaySide.LEFT) area.left + margin else area.right - margin - size
        val first = area.top + margin
        val last = max(first, area.bottom - margin - size)
        val lowest = max(first, area.floor - margin - size)
        val y = min(first + (spot.along.coerceIn(0.0, 1.0) * (last - first)).roundToInt(), lowest)
        val wanted = OverlayPlacement(x, y, size)
        if (avoid == null || !wanted.bounds.touches(avoid, gap)) return wanted
        return listOf(avoid.top - gap - size, avoid.bottom + gap)
            .filter { it in first..min(last, lowest) }
            .minByOrNull { abs(it - y) }
            ?.let { wanted.copy(y = it) } ?: wanted
    }

    fun land(
        x: Double,
        y: Double,
        size: Int,
        velocityX: Double,
        velocityY: Double,
        area: OverlayArea,
    ): DockSpot {
        val margin = (MARGIN * area.density).roundToInt()
        val first = area.top + margin
        val range = area.bottom - margin - size - first
        val landed = Throwing.landing(y, velocityY)
        return DockSpot(
            Throwing.side(x + size / 2.0, velocityX, area),
            if (range <= 0) 0.0 else ((landed - first) / range).coerceIn(0.0, 1.0),
        )
    }

    fun opensUp(dialTop: Int, dialSize: Int, height: Int, area: OverlayArea): Boolean =
        dialTop + height > area.floor && dialTop + dialSize - height >= area.top
}

object BubbleLayout {
    const val MARGIN = 12.0

    fun place(spot: BubbleSpot, area: OverlayArea): OverlayPlacement {
        val margin = px(MARGIN, area)
        val size = px(fitted(spot.size, area), area)
        val x =
            if (spot.side == OverlaySide.LEFT) area.left + margin else area.right - margin - size
        val first = area.top + margin
        val range = max(0, area.bottom - margin - size - first)
        val lowest = max(first, area.floor - margin - size)
        return OverlayPlacement(
            x,
            min(first + (spot.along.coerceIn(0.0, 1.0) * range).roundToInt(), lowest),
            size,
        )
    }

    /**
     * Where a bubble waits while Cap itself is in front: at the top of the [room] left for it, on
     * its own side, and no bigger than the room.
     */
    fun rest(spot: BubbleSpot, area: OverlayArea, room: OverlayBounds): OverlayPlacement {
        val margin = px(MARGIN, area)
        val left = max(area.left, room.left) + margin
        val right = min(area.right, room.right) - margin
        val top = max(area.top, room.top) + margin
        val bottom = min(area.floor, room.bottom) - margin
        val size = min(px(fitted(spot.size, area), area), max(1, min(right - left, bottom - top)))
        return OverlayPlacement(
            if (spot.side == OverlaySide.LEFT) left else right - size,
            top,
            size,
        )
    }

    /** The spot whose middle is at [centre], so a bubble can start exactly where it was seen. */
    fun at(side: OverlaySide, centre: Double, size: Double, area: OverlayArea): BubbleSpot {
        val margin = px(MARGIN, area)
        val across = px(fitted(size, area), area)
        val first = area.top + margin
        val range = area.bottom - margin - across - first
        val along = if (range <= 0) 0.0 else (centre - across / 2.0 - first) / range
        return BubbleSpot(side, along, size).held()
    }

    fun land(
        x: Double,
        y: Double,
        size: Double,
        velocityX: Double,
        velocityY: Double,
        area: OverlayArea,
    ): BubbleSpot {
        val centre = Throwing.landing(y + size / 2.0, velocityY)
        return BubbleSpot(
            Throwing.side(x + size / 2.0, velocityX, area),
            if (centre < (area.top + area.floor) / 2.0) 0.0 else 1.0,
            size / area.density,
        )
    }

    fun resize(spot: BubbleSpot, scale: Double, area: OverlayArea): BubbleSpot =
        spot.copy(size = fitted(spot.size * scale, area))

    fun step(spot: BubbleSpot, area: OverlayArea): BubbleSpot =
        spot.copy(
            size =
                fitted(
                    if (spot.size < (BubbleSpot.DEFAULT.size + BubbleSpot.LARGE) / 2)
                        BubbleSpot.LARGE
                    else BubbleSpot.DEFAULT.size,
                    area,
                )
        )

    fun legacyArea(
        appWidth: Int,
        appHeight: Int,
        cutoutLeft: Int,
        cutoutTop: Int,
        statusBar: Int,
        density: Double,
    ): OverlayArea =
        OverlayArea(
            cutoutLeft,
            max(statusBar, cutoutTop),
            cutoutLeft + appWidth,
            cutoutTop + appHeight,
            density,
        )

    private fun fitted(size: Double, area: OverlayArea): Double {
        val limit = (min(area.width, area.height) / area.density - 2 * MARGIN) / 2
        return min(size.coerceIn(BubbleSpot.MIN_SIZE, BubbleSpot.MAX_SIZE), max(1.0, limit))
    }

    private fun px(dp: Double, area: OverlayArea): Int = (dp * area.density).roundToInt()
}

sealed interface OverlayStep {
    data object Explain : OverlayStep

    data object OpenSettings : OverlayStep

    data class Record(val overlay: Boolean) : OverlayStep
}

class OverlayPermissionFlow(val declined: Boolean, inSettings: Boolean = false) {
    var inSettings = inSettings
        private set

    fun start(granted: Boolean): OverlayStep {
        inSettings = false
        return when {
            granted -> OverlayStep.Record(true)
            declined -> OverlayStep.Record(false)
            else -> OverlayStep.Explain
        }
    }

    fun allow(): OverlayStep {
        inSettings = true
        return OverlayStep.OpenSettings
    }

    fun notNow(): OverlayStep {
        inSettings = false
        return OverlayStep.Record(false)
    }

    fun returned(granted: Boolean): OverlayStep? {
        if (!inSettings) return null
        inSettings = false
        return OverlayStep.Record(granted)
    }
}
