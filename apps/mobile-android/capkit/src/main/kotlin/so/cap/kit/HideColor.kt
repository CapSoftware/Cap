package so.cap.kit

import kotlin.math.max
import kotlin.math.min
import kotlin.math.roundToInt

object HideColor {
    /** The plain colour most common in and just around a box, so a solid cover looks like paper. */
    fun around(pixels: IntArray, width: Int, height: Int, box: HideBox): Rgb {
        val margin = max(MIN_MARGIN, box.height * height * MARGIN)
        val left = (box.x * width - margin).roundToInt().coerceIn(0, width - 1)
        val right = (box.right * width + margin).roundToInt().coerceIn(left + 1, width)
        val top = (box.y * height - margin).roundToInt().coerceIn(0, height - 1)
        val bottom = (box.bottom * height + margin).roundToInt().coerceIn(top + 1, height)
        val step = max(1, min(right - left, bottom - top) / SAMPLES)
        val counts = IntArray(1 shl (3 * BITS))
        fun bin(pixel: Int): Int {
            val red = (pixel shr (16 + 8 - BITS)) and MASK
            val green = (pixel shr (8 + 8 - BITS)) and MASK
            val blue = (pixel shr (8 - BITS)) and MASK
            return (red shl (2 * BITS)) or (green shl BITS) or blue
        }
        for (y in top until bottom step step) for (x in left until right step step) counts[
            bin(pixels[y * width + x])]++
        val most = counts.indices.maxBy { counts[it] }
        var red = 0L
        var green = 0L
        var blue = 0L
        for (y in top until bottom step step) {
            for (x in left until right step step) {
                val pixel = pixels[y * width + x]
                if (bin(pixel) != most) continue
                red += (pixel shr 16) and 0xFF
                green += (pixel shr 8) and 0xFF
                blue += pixel and 0xFF
            }
        }
        val count = counts[most].toDouble()
        return Rgb(
            (red / count).roundToInt(),
            (green / count).roundToInt(),
            (blue / count).roundToInt(),
        )
    }

    private const val BITS = 4
    private const val MASK = (1 shl BITS) - 1
    private const val MARGIN = 0.25
    private const val MIN_MARGIN = 2.0
    private const val SAMPLES = 60
}
