package so.cap.kit

import kotlin.math.abs

/** Which part of a tall picture a wide tile shows, so that a page with an empty top isn't blank. */
object TellingStrip {
    /** Pictures are looked at this many pixels wide. */
    const val WIDTH = 54

    private const val STRIP = WIDTH * 9 / 16

    /**
     * The first row of the strip to show, or null when the [usual] one says enough. When it
     * doesn't, the strip that says the most is shown, with what it says in its middle.
     */
    fun top(pixels: IntArray, usual: Int): Int? {
        val rows = pixels.size / WIDTH
        val last = rows - STRIP
        if (last <= 0) return null
        val before = IntArray(rows + 1)
        for (row in 0 until rows) before[row + 1] = before[row] + detail(pixels, row)
        val said = IntArray(last + 1) { before[it + STRIP] - before[it] }
        val most = said.max()
        if (said[usual.coerceIn(0, last)] * ENOUGH >= most) return null
        val first = said.indexOfFirst { it == most }
        var end = first
        while (end < last && said[end + 1] == most) end++
        return (first + end) / 2
    }

    // One loud row, like a picture's edge, says no more than a line of text.
    private fun detail(pixels: IntArray, row: Int): Int {
        val start = row * WIDTH
        val steps =
            (start + 1 until start + WIDTH).sumOf { x ->
                abs(light(pixels[x]) - light(pixels[x - 1])).takeIf { it >= NOISE } ?: 0
            }
        return steps.coerceAtMost(LOUDEST)
    }

    private fun light(pixel: Int) =
        ((pixel shr 16 and 0xFF) * 3 + (pixel shr 8 and 0xFF) * 6 + (pixel and 0xFF)) / 10

    private const val ENOUGH = 5
    private const val NOISE = 4
    private const val LOUDEST = 160
}
