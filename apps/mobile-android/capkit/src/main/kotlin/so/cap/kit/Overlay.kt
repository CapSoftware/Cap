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

data class OverlaySize(val width: Int, val height: Int)

data class DockSpot(val side: OverlaySide, val along: Double) {
    fun held(): DockSpot = copy(along = along.coerceIn(0.0, 1.0))

    companion object {
        val DEFAULT = DockSpot(OverlaySide.RIGHT, 0.58)
    }
}

object Throwing {
    private const val GLIDE_SECONDS = 0.28

    fun landing(position: Double, velocity: Double): Double = position + velocity * GLIDE_SECONDS

    fun side(centre: Double, velocity: Double, area: OverlayArea): OverlaySide =
        if (landing(centre, velocity) < (area.left + area.right) / 2.0) OverlaySide.LEFT
        else OverlaySide.RIGHT
}

/**
 * Who moves when two floating pieces want the same place. The keyboard and Cap's own buttons stand,
 * the controls keep their place, the camera gives way to them, and a message fits in what is left.
 */
object OverlayRoom {
    const val GAP = 8.0
    private const val MESSAGE_LIFT = 20.0

    /**
     * The nearest place to [wanted] that leaves [controls] free. The camera only gets smaller where
     * no side of the controls has room for all of it.
     */
    fun giveWay(
        wanted: OverlayPlacement,
        area: OverlayArea,
        controls: OverlayBounds?,
    ): OverlayPlacement {
        val gap = px(GAP, area)
        if (controls == null || !wanted.bounds.touches(controls, gap)) return wanted
        val margin = px(BubbleLayout.MARGIN, area)
        val whole =
            OverlayBounds(
                area.left + margin,
                area.top + margin,
                area.right - margin,
                area.floor - margin,
            )
        return listOf(
                whole.copy(bottom = controls.top - gap),
                whole.copy(top = controls.bottom + gap),
                whole.copy(right = controls.left - gap),
                whole.copy(left = controls.right + gap),
            )
            .filter { it.right > it.left && it.bottom > it.top }
            .map { side ->
                val size = min(wanted.size, min(side.right - side.left, side.bottom - side.top))
                OverlayPlacement(
                    wanted.x.coerceIn(side.left, side.right - size),
                    wanted.y.coerceIn(side.top, side.bottom - size),
                    size,
                )
            }
            .minWithOrNull(
                compareByDescending(OverlayPlacement::size).thenBy {
                    abs(it.x - wanted.x) + abs(it.y - wanted.y)
                }
            ) ?: wanted
    }

    /**
     * The lowest place for a message: in the middle if that is free, else beside [others], else
     * above them. [shapes] are the ways it can be set, the best one first.
     */
    fun message(
        shapes: List<OverlaySize>,
        area: OverlayArea,
        others: List<OverlayBounds>,
    ): OverlayBounds {
        val gap = px(GAP, area)
        val lowest = area.floor - px(MESSAGE_LIFT, area)
        val levels =
            listOf(lowest) + others.map { it.top - gap }.filter { it < lowest }.sorted().reversed()
        for (bottom in levels) {
            for (shape in shapes) {
                val top = bottom - shape.height
                if (top < area.top) continue
                val left = across(shape.width, top, bottom, area, others) ?: continue
                return OverlayBounds(left, top, left + shape.width, bottom)
            }
        }
        val shape = shapes.first()
        val left = (area.left + area.right - shape.width) / 2
        return OverlayBounds(left, lowest - shape.height, left + shape.width, lowest)
    }

    private fun across(
        width: Int,
        top: Int,
        bottom: Int,
        area: OverlayArea,
        others: List<OverlayBounds>,
    ): Int? {
        val gap = px(GAP, area)
        val margin = px(BubbleLayout.MARGIN, area)
        val middle = (area.left + area.right - width) / 2
        val level = others.filter { it.top < bottom + gap && it.bottom > top - gap }
        val edges =
            (listOf(area.left + margin, middle, area.right - margin - width) +
                level.flatMap { listOf(it.left - gap - width, it.right + gap) })
        val free = edges.filter { left ->
            left >= area.left + margin &&
                left + width <= area.right - margin &&
                level.none { it.left - gap < left + width && it.right + gap > left }
        }
        val nearest = free.minByOrNull { abs(it - middle) } ?: return null
        if (nearest == middle) return nearest
        // In the middle of the space that is left, rather than against its edge.
        val from =
            level.filter { it.right + gap <= nearest }.maxOfOrNull { it.right + gap }
                ?: (area.left + margin)
        val to =
            level.filter { it.left - gap >= nearest + width }.minOfOrNull { it.left - gap }
                ?: (area.right - margin)
        return (from + to - width) / 2
    }

    private fun px(dp: Double, area: OverlayArea): Int = (dp * area.density).roundToInt()
}

object DockLayout {
    const val MARGIN = 6.0
    private const val WIDE_ALONG = 0.36

    // Until it is moved it stands below the middle of a tall screen, clear of a widget at the top.
    // On a wide one that would be the camera's place.
    private fun along(spot: DockSpot, area: OverlayArea): Double =
        if (spot == DockSpot.DEFAULT && area.right - area.left > area.bottom - area.top) WIDE_ALONG
        else spot.along.coerceIn(0.0, 1.0)

    fun place(spot: DockSpot, size: Int, area: OverlayArea): OverlayPlacement {
        val margin = (MARGIN * area.density).roundToInt()
        val x =
            if (spot.side == OverlaySide.LEFT) area.left + margin else area.right - margin - size
        val first = area.top + margin
        val last = max(first, area.bottom - margin - size)
        val lowest = max(first, area.floor - margin - size)
        return OverlayPlacement(
            x,
            min(first + (along(spot, area) * (last - first)).roundToInt(), lowest),
            size,
        )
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
