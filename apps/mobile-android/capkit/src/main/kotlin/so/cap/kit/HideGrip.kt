package so.cap.kit

import kotlin.math.abs
import kotlin.math.hypot
import kotlin.math.max
import kotlin.math.min

/** What a finger has hold of on a hidden area. */
enum class HideGrip(private val left: Boolean, private val top: Boolean) {
    INSIDE(false, false),
    TOP_LEFT(true, true),
    TOP_RIGHT(false, true),
    BOTTOM_LEFT(true, false),
    BOTTOM_RIGHT(false, false);

    /** Where [box] is once the finger has moved this far. It stays on the picture. */
    fun dragged(box: HideBox, dx: Double, dy: Double): HideBox {
        if (this == INSIDE)
            return box.copy(
                x = (box.x + dx).coerceIn(min(0.0, box.x), max(1 - box.width, box.x)),
                y = (box.y + dy).coerceIn(min(0.0, box.y), max(1 - box.height, box.y)),
            )
        val x = corner(if (left) box.x else box.right, dx, if (left) box.right else box.x)
        val y = corner(if (top) box.y else box.bottom, dy, if (top) box.bottom else box.y)
        return HideBox.between(
            x,
            y,
            if (left) box.right else box.x,
            if (top) box.bottom else box.y,
        )
    }

    private fun corner(from: Double, by: Double, opposite: Double): Double {
        val to = (from + by).coerceIn(min(0.0, from), max(1.0, from))
        val side = if (from < opposite) -1 else 1
        return if ((to - opposite) * side >= Hiding.MIN_SIZE) to
        else opposite + side * Hiding.MIN_SIZE
    }

    companion object {
        /**
         * What is under a finger, with all lengths in the same unit. Corners reach [reach] outwards
         * but only a third of the way in, so even a thin row keeps a middle to move it by.
         */
        fun at(
            x: Double,
            y: Double,
            left: Double,
            top: Double,
            right: Double,
            bottom: Double,
            reach: Double,
        ): HideGrip? {
            val corner =
                if (x < (left + right) / 2) if (y < (top + bottom) / 2) TOP_LEFT else BOTTOM_LEFT
                else if (y < (top + bottom) / 2) TOP_RIGHT
                else BOTTOM_RIGHT
            val aside = if (corner.left) x - left else right - x
            val along = if (corner.top) y - top else bottom - y
            val near = hypot(aside, along) <= reach
            val shallow = aside < (right - left) / 3 && along < (bottom - top) / 3
            if (near && shallow) return corner
            val slack = max(0.0, (reach - min(right - left, bottom - top)) / 2)
            val within =
                abs(x - (left + right) / 2) <= (right - left) / 2 + slack &&
                    abs(y - (top + bottom) / 2) <= (bottom - top) / 2 + slack
            return if (within) INSIDE else null
        }
    }
}
