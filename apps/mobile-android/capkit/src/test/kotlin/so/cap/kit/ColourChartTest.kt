package so.cap.kit

import kotlin.math.roundToInt
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class ColourChartTest {
    private val matrices = YuvMatrix.ALL

    @Test
    fun theChartComesBackOnlyUnderTheMatrixItWasCompressedWith() {
        for (used in matrices) {
            val numbers = ColourChart.colours.map { used.numbers(it) }

            assertEquals(used, ColourChart.encoder { matrix -> numbers.map { matrix.rgb(it) } })
        }
    }

    @Test
    fun aPhoneThatReadsWithAnotherMatrixIsFoundOut() {
        for (used in matrices) {
            val numbers = ColourChart.colours.map { used.numbers(it) }
            val right = numbers.map { used.rgb(it) }
            for (other in matrices - used) {
                assertFalse(
                    "$used as $other",
                    ColourChart.same(numbers.map { other.rgb(it) }, right),
                )
            }
            assertTrue(ColourChart.same(right.map { it.copy(green = it.green + 1) }, right))
        }
    }

    @Test
    fun coloursThatNoMatrixExplainsAreNotGuessedAt() {
        val faded = ColourChart.colours.map { Rgb(it.red / 2 + 60, it.green / 2 + 60, it.blue) }

        assertNull(ColourChart.encoder { faded })
    }

    @Test
    fun aShaderGetsTheSameColours() {
        for (matrix in matrices) {
            for ((y, u, v) in
                listOf(Triple(16, 128, 128), Triple(90, 60, 200), Triple(180, 170, 90))) {
                val numbers = listOf(y, u, v).mapIndexed { at, it -> it / 255f - matrix.zero[at] }
                val colour =
                    (0..2).map { channel ->
                        val value =
                            numbers.indices.sumOf {
                                (matrix.columns[it * 3 + channel] * numbers[it]).toDouble()
                            }
                        (value.coerceIn(0.0, 1.0) * 255).roundToInt()
                    }

                val whole = matrix.argb(y, u, v)
                assertEquals(
                    listOf(whole shr 16 and 255, whole shr 8 and 255, whole and 255),
                    colour,
                )
            }
        }
    }

    private fun YuvMatrix.rgb(numbers: Triple<Int, Int, Int>): Rgb {
        val colour = argb(numbers.first, numbers.second, numbers.third)
        return Rgb(colour shr 16 and 255, colour shr 8 and 255, colour and 255)
    }

    /** The numbers that give [colour] back, by trying what is near. */
    private fun YuvMatrix.numbers(colour: Rgb): Triple<Int, Int, Int> {
        fun away(at: Triple<Int, Int, Int>): Int {
            val made = rgb(at)
            val red = made.red - colour.red
            val green = made.green - colour.green
            val blue = made.blue - colour.blue
            return red * red + green * green + blue * blue
        }
        var best = Triple(128, 128, 128)
        while (true) {
            val near =
                (-2..2).flatMap { y ->
                    (-2..2).flatMap { u ->
                        (-2..2).map { v ->
                            Triple(
                                (best.first + y).coerceIn(0, 255),
                                (best.second + u).coerceIn(0, 255),
                                (best.third + v).coerceIn(0, 255),
                            )
                        }
                    }
                }
            val next = near.minBy(::away)
            if (away(next) >= away(best)) return best
            best = next
        }
    }
}
