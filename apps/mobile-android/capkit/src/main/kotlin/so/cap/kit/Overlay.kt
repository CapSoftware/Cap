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
        val DEFAULT = BubbleSpot(OverlaySide.RIGHT, 0.65, 116.0)
    }
}

data class OverlayArea(
    val left: Int,
    val top: Int,
    val right: Int,
    val bottom: Int,
    val density: Double,
) {
    val width: Int
        get() = right - left

    val height: Int
        get() = bottom - top
}

data class OverlayPlacement(val x: Int, val y: Int, val size: Int)

object BubbleLayout {
    const val MARGIN = 12.0
    const val GAP = 8.0

    fun place(spot: BubbleSpot, area: OverlayArea): OverlayPlacement {
        val margin = px(MARGIN, area)
        val size = px(fitted(spot.size, area), area)
        val x =
            if (spot.side == OverlaySide.LEFT) area.left + margin else area.right - margin - size
        val first = area.top + margin
        val range = max(0, area.bottom - margin - size - first)
        return OverlayPlacement(
            x,
            first + (spot.along.coerceIn(0.0, 1.0) * range).roundToInt(),
            size,
        )
    }

    fun snap(x: Int, y: Int, size: Int, area: OverlayArea): BubbleSpot {
        val margin = px(MARGIN, area)
        val side =
            if (x + size / 2.0 < (area.left + area.right) / 2.0) OverlaySide.LEFT
            else OverlaySide.RIGHT
        val first = area.top + margin
        val range = area.bottom - margin - size - first
        val along = if (range <= 0) 0.0 else ((y - first).toDouble() / range).coerceIn(0.0, 1.0)
        return BubbleSpot(side, along, size / area.density)
    }

    fun resize(spot: BubbleSpot, scale: Double, area: OverlayArea): BubbleSpot =
        spot.copy(size = fitted(spot.size * scale, area))

    fun controls(
        bubble: OverlayPlacement?,
        spot: BubbleSpot,
        width: Int,
        height: Int,
        area: OverlayArea,
    ): Pair<Int, Int> {
        val x: Int
        val y: Int
        if (bubble == null) {
            val margin = px(MARGIN, area)
            x = if (spot.side == OverlaySide.LEFT) area.left else area.right - width
            val first = area.top + margin
            val range = max(0, area.bottom - margin - height - first)
            y = first + (spot.along.coerceIn(0.0, 1.0) * range).roundToInt()
        } else {
            val gap = px(GAP, area)
            x =
                if (spot.side == OverlaySide.LEFT) bubble.x + bubble.size + gap
                else bubble.x - gap - width
            y = bubble.y + (bubble.size - height) / 2
        }
        return x.coerceIn(area.left, max(area.left, area.right - width)) to
            y.coerceIn(area.top, max(area.top, area.bottom - height))
    }

    fun toolbar(
        bubble: OverlayPlacement?,
        requested: Pair<Int, Int>?,
        width: Int,
        height: Int,
        area: OverlayArea,
    ): Pair<Int, Int> {
        val lastX = max(area.left, area.right - width)
        val lastY = max(area.top, area.bottom - height)
        val x = (requested?.first ?: (area.left + lastX) / 2).coerceIn(area.left, lastX)
        val y =
            (requested?.second ?: lastY - min(px(104.0, area), area.height / 8)).coerceIn(
                area.top,
                lastY,
            )
        if (bubble == null) return x to y

        val gap = px(GAP, area)
        val above = bubble.y - gap - height
        val below = bubble.y + bubble.size + gap
        val left = bubble.x - gap - width
        val right = bubble.x + bubble.size + gap
        if (x <= left || x >= right || y <= above || y >= below) return x to y
        return listOf(x to above, x to below, left to y, right to y)
            .filter { (a, b) -> a in area.left..lastX && b in area.top..lastY }
            .minByOrNull { (a, b) -> abs(x - a) + abs(y - b) } ?: (x to y)
    }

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
