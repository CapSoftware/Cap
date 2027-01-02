package so.cap.kit

import kotlin.math.abs
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * Screens photographed on a phone while a page was scrolled by hand, every fourth column of them.
 * Nobody knows how long these pages are, so what each screen showed is looked for on the result.
 */
class RealPagesTest {
    @Test fun anArticleInABrowser() = comesOutWhole("wiki")

    @Test fun androidsSettings() = comesOutWhole("settings", stretched = 2..5)

    @Test fun thumbnailsInARowOfCards() = comesOutWhole("library", stretched = 5..5)

    /**
     * Android stretches a page that is pulled past its end, so its rows are further apart than they
     * should be. Nothing of a [stretched] screen may reach the page.
     */
    private fun comesOutWhole(name: String, stretched: IntRange = IntRange.EMPTY) {
        val screens = screens(name)
        val stitcher = ScrollStitcher(screens.first().height - CONTROL)
        val page = mutableMapOf<Int, List<Int>>()
        for ((index, screen) in screens.withIndex()) {
            val frame = screen.frame()
            val step =
                if (index == screens.lastIndex) stitcher.finish(frame) else stitcher.add(frame)
            val expected =
                if (index in stretched) StitchStep.Outcome.LOST else StitchStep.Outcome.PLACED
            assertEquals("screen $index", expected, step.outcome)
            if (index in stretched)
                assertEquals("screen $index", emptyList<PageCopy>(), step.copies)
            for (copy in step.copies) for (row in 0 until copy.rows) {
                page[copy.pageTop + row] = screen.row(copy.frameTop + row)
            }
        }
        val rows = (stitcher.top until stitcher.end).map { checkNotNull(page[it]) }

        var from = 0
        for ((index, screen) in screens.withIndex()) {
            if (index in stretched) continue
            val last = index == screens.lastIndex
            val top =
                (from..rows.size - screen.height + CONTROL).minBy { screen.distance(rows, it) }
            val alike = screen.alike(rows, top)
            assertTrue("$alike of screen $index is on the page at $top", alike >= MOST)
            if (last) assertEquals("the end", rows.size, top + screen.height)
            from = top
        }
    }

    private class Screen(val width: Int, val height: Int, val pixels: IntArray) {
        fun row(row: Int): List<Int> = pixels.asList().subList(row * width, (row + 1) * width)

        fun frame() =
            ScrollFrame.of(width, height) { row, into ->
                pixels.copyInto(into, 0, row * width, (row + 1) * width)
            }

        /**
         * How much of this screen, below any header and above the control, is on [page] at [top]. A
         * browser draws a moving page between pixels, which softens it, so close is enough.
         */
        fun alike(page: List<List<Int>>, top: Int): Float {
            val parts = height / 4..height - CONTROL - PART step PART
            return parts.count { part ->
                (part until part + PART step 2).sumOf { difference(row(it), page[top + it]) } <
                    PART / 2 * width * CLOSE
            } / parts.count().toFloat()
        }

        /** How far this screen is from what [page] shows at [top], from a few of its rows. */
        fun distance(page: List<List<Int>>, top: Int): Int =
            (height / 4 until height - CONTROL step 16).sumOf {
                difference(row(it), page[top + it])
            }

        private fun difference(one: List<Int>, other: List<Int>): Int =
            one.indices.sumOf { abs((one[it] shr 8 and 0xFF) - (other[it] shr 8 and 0xFF)) }
    }

    private fun screens(name: String): List<Screen> =
        generateSequence(0) { it + 1 }
            .map { javaClass.getResourceAsStream("/scrolls/$name/$it.png") }
            .takeWhile { it != null }
            .map { stream ->
                checkNotNull(PngReader.open(checkNotNull(stream))).use {
                    val pixels = IntArray(it.width * it.height)
                    it.read(pixels, it.height)
                    Screen(it.width, it.height, pixels)
                }
            }
            .toList()

    private companion object {
        const val CONTROL = 340
        const val PART = 40
        const val CLOSE = 8
        const val MOST = 0.85f
    }
}
