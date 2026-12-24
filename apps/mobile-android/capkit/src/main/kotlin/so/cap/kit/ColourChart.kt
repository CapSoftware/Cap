package so.cap.kit

import kotlin.math.abs

/**
 * Colours that come out differently under every [YuvMatrix] and are cut short by none, so a picture
 * of them tells which one was used.
 */
object ColourChart {
    const val COLUMNS = 3
    const val ROWS = 4

    /** What compressing a flat colour can cost it. */
    private const val COMPRESSED = 4

    /** What rounding can cost a colour that is worked out in two ways. */
    private const val ROUNDED = 2

    val colours: List<Rgb> =
        listOf(
            Rgb(170, 70, 70),
            Rgb(70, 170, 70),
            Rgb(70, 70, 170),
            Rgb(170, 170, 70),
            Rgb(70, 170, 170),
            Rgb(170, 70, 170),
            Rgb(40, 40, 40),
            Rgb(128, 128, 128),
            Rgb(215, 215, 215),
            Rgb(200, 120, 70),
            Rgb(90, 140, 210),
            Rgb(102, 208, 97),
        )

    /**
     * The matrix the encoder compressed the chart with, if [read] gives the chart back with one.
     */
    fun encoder(read: (YuvMatrix) -> List<Rgb>): YuvMatrix? {
        val (matrix, away) = YuvMatrix.ALL.map { it to away(read(it), colours) }.minBy { it.second }
        return matrix.takeIf { away <= COMPRESSED }
    }

    fun same(one: List<Rgb>, other: List<Rgb>): Boolean = away(one, other) <= ROUNDED

    private fun away(one: List<Rgb>, other: List<Rgb>): Int =
        one.zip(other).maxOf { (a, b) ->
            maxOf(abs(a.red - b.red), abs(a.green - b.green), abs(a.blue - b.blue))
        }
}
