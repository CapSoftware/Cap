package so.cap.kit

import kotlin.math.PI
import kotlin.math.abs
import kotlin.math.cos
import kotlin.math.hypot
import kotlin.math.sin
import kotlin.random.Random
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class InkTest {
    private val density = 2.6f

    private fun draw(
        points: List<Pair<Float, Float>>,
        gapMillis: Long = 8,
        width: Float = 12f,
        even: Boolean = false,
    ): InkLine {
        val pen = InkPen(width, density, even)
        pen.begin(points[0].first, points[0].second, 0)
        points.drop(1).forEachIndexed { index, (x, y) -> pen.move(x, y, (index + 1) * gapMillis) }
        return pen.lift()
    }

    private fun straight(length: Float, step: Float) =
        (0..(length / step).toInt()).map { it * step to 100f }

    private fun wobbly(points: List<Pair<Float, Float>>, by: Float): List<Pair<Float, Float>> {
        val random = Random(7)
        return points.map { (x, y) ->
            x + random.nextFloat() * by - by / 2 to y + random.nextFloat() * by - by / 2
        }
    }

    private fun round(turns: Double, halfWidth: Float, halfHeight: Float, steps: Int = 80) =
        (0..steps).map {
            val angle = 0.4 + 2 * PI * turns * it / steps
            (500 + cos(angle) * halfWidth).toFloat() to (700 + sin(angle) * halfHeight).toFloat()
        }

    private fun corners(vararg points: Pair<Float, Float>, steps: Int = 20) =
        points.toList().zipWithNext().flatMap { (from, to) ->
            (0 until steps).map {
                val share = it.toFloat() / steps
                mix(from.first, to.first, share) to mix(from.second, to.second, share)
            }
        } + points.last()

    @Test
    fun theLineStartsAndEndsUnderTheFinger() {
        val line = draw(straight(400f, 8f))
        assertEquals(0f, line.x(0), 0f)
        assertEquals(400f, line.x(line.size - 1), 0.01f)
    }

    @Test
    fun aPointAlreadyDrawnNeverMoves() {
        val pen = InkPen(12f, density, even = false)
        pen.begin(0f, 0f, 0)
        val seen = ArrayList<Triple<Float, Float, Float>>()
        for (index in 1..60) {
            val first = pen.move(index * 9f, sin(index / 5.0).toFloat() * 80, index * 8L)
            assertEquals(seen.size + 1, first)
            for (at in first until pen.line.size) {
                seen += Triple(pen.line.x(at), pen.line.y(at), pen.line.width(at))
            }
        }
        seen.forEachIndexed { index, (x, y, width) ->
            assertEquals(x, pen.line.x(index + 1), 0f)
            assertEquals(y, pen.line.y(index + 1), 0f)
            assertEquals(width, pen.line.width(index + 1), 0f)
        }
    }

    @Test
    fun aQuickLineIsThinnerThanASlowOne() {
        val slow = draw(straight(600f, 4f), gapMillis = 16)
        val quick = draw(straight(600f, 40f), gapMillis = 6)
        assertTrue(slow.width(slow.size / 2) > 12f)
        assertTrue(quick.width(quick.size / 2) < 8f)
    }

    @Test
    fun theLineThinsOutAtBothEnds() {
        val line = draw(straight(600f, 8f))
        val middle = line.width(line.size / 2)
        assertTrue(line.width(0) < middle * 0.6f)
        assertTrue(line.width(line.size - 1) < middle * 0.6f)
    }

    @Test
    fun aCornerIsSmoothedWithoutStrayingFromTheFinger() {
        val path = corners(0f to 0f, 300f to 0f, 300f to 300f)
        val line = draw(path)
        for (index in 0 until line.size) {
            val away = path.minOf { (x, y) -> hypot(x - line.x(index), y - line.y(index)) }
            assertTrue(away < 9f)
        }
    }

    @Test
    fun aTapLeavesADot() {
        val line = draw(listOf(40f to 50f))
        val outline = InkOutline.of(line).single()
        val left = outline.filterIndexed { index, _ -> index % 2 == 0 }.min()
        val right = outline.filterIndexed { index, _ -> index % 2 == 0 }.max()
        assertEquals(18f, right - left, 0.5f)
    }

    @Test
    fun theOutlineIsAsWideAsTheLineAndWindsOneWay() {
        val line = draw(straight(400f, 8f), even = true)
        val outline = InkOutline.of(line).single()
        val across = outline.filterIndexed { index, _ -> index % 2 == 1 }
        assertEquals(12f, across.max() - across.min(), 0.1f)
        val back = draw(corners(0f to 0f, 200f to 0f, 0f to 4f), even = true)
        val contours = InkOutline.of(back)
        assertTrue(contours.size > 1)
        assertTrue(contours.dropLast(1).all { signedArea(it) > 0 })
        assertTrue(signedArea(outline) > 0)
    }

    private fun signedArea(points: FloatArray): Float {
        var twice = 0f
        val count = points.size / 2
        for (index in 0 until count) {
            val next = (index + 1) % count
            twice +=
                points[index * 2] * points[next * 2 + 1] - points[next * 2] * points[index * 2 + 1]
        }
        return twice / 2
    }

    @Test
    fun anArrowStraightensFromTheFirstPointToTheLast() {
        val bowed = (0..60).map { it * 8f to 300f + sin(it / 60.0 * PI).toFloat() * 60 + it * 3f }
        val line = draw(bowed)
        val arrow = checkNotNull(InkShapes.arrow(line, 12f, density))
        val tidy = arrow.at(1f)
        assertEquals(InkForm.ARROW, arrow.form)
        assertEquals(480f, tidy.x(tidy.size - 1), 0.5f)
        assertEquals(480f, tidy.y(tidy.size - 1), 0.5f)
        for (index in 0 until tidy.size) {
            val share = index / (tidy.size - 1f)
            assertEquals(480f * share, tidy.x(index), 0.5f)
            assertEquals(300f + 180f * share, tidy.y(index), 0.5f)
        }
        assertEquals(2, arrow.head(1f, density).size)
        assertTrue(arrow.head(0f, density).isEmpty())
    }

    @Test
    fun anArrowAlmostLevelBecomesLevel() {
        val line = draw((0..50).map { it * 8f to 300f + it * 0.3f })
        val tidy = checkNotNull(InkShapes.arrow(line, 12f, density)).at(1f)
        assertEquals(300f, tidy.y(tidy.size - 1), 0.01f)
    }

    @Test
    fun tidyInkStartsAsTheHandDrewIt() {
        val line = draw(wobbly(round(1.0, 200f, 200f), 14f))
        val shape = checkNotNull(InkShapes.shape(line, 12f, density))
        assertEquals(line.x(0), shape.at(0f).x(0), 0.01f)
        assertEquals(line.y(0), shape.at(0f).y(0), 0.01f)
    }

    @Test
    fun aWobblyRoundBecomesACircle() {
        val shape =
            checkNotNull(InkShapes.shape(draw(wobbly(round(1.0, 200f, 188f), 16f)), 12f, density))
        assertEquals(InkForm.CIRCLE, shape.form)
        val tidy = shape.at(1f)
        val reaches = (0 until tidy.size).map { hypot(tidy.x(it) - 500f, tidy.y(it) - 700f) }
        assertTrue(reaches.max() - reaches.min() < 14f)
    }

    @Test
    fun aLongRoundStaysAnEllipse() {
        val tidy = checkNotNull(InkShapes.shape(draw(round(1.0, 260f, 90f)), 12f, density)).at(1f)
        val across = (0 until tidy.size).maxOf(tidy::x) - (0 until tidy.size).minOf(tidy::x)
        val down = (0 until tidy.size).maxOf(tidy::y) - (0 until tidy.size).minOf(tidy::y)
        assertEquals(520f, across, 12f)
        assertEquals(180f, down, 12f)
    }

    @Test
    fun goingRoundABitTooFarStillMakesACircle() {
        val shape = InkShapes.shape(draw(round(1.2, 180f, 180f)), 12f, density)
        assertEquals(InkForm.CIRCLE, shape?.form)
    }

    @Test
    fun aWobblyBoxBecomesABoxInEitherDirection() {
        val box = corners(300f to 300f, 700f to 310f, 690f to 560f, 305f to 550f, 302f to 304f)
        for (path in listOf(box, box.reversed())) {
            val shape = checkNotNull(InkShapes.shape(draw(wobbly(path, 10f)), 12f, density))
            assertEquals(InkForm.BOX, shape.form)
            val drawn = shape.at(0f)
            val tidy = shape.at(1f)
            val furthest =
                (0 until tidy.size).maxOf {
                    hypot(tidy.x(it) - drawn.x(it), tidy.y(it) - drawn.y(it))
                }
            assertTrue("$furthest", furthest < 60f)
        }
    }

    @Test
    fun anOpenScribbleIsLeftAlone() {
        val zigzag = corners(0f to 0f, 200f to 200f, 400f to 0f, 600f to 200f)
        assertNull(InkShapes.shape(draw(zigzag), 12f, density))
    }

    @Test
    fun anUnderlineWithTheShapeToolBecomesALine() {
        val line = draw(wobbly(straight(500f, 10f), 6f))
        assertEquals(InkForm.LINE, InkShapes.shape(line, 12f, density)?.form)
    }

    @Test
    fun theMarkerStraightensOverTextButNotRoundACorner() {
        assertNotNull(InkShapes.marker(draw(wobbly(straight(500f, 10f), 12f)), 40f, density))
        val corner = corners(0f to 0f, 300f to 0f, 300f to 300f)
        assertNull(InkShapes.marker(draw(corner), 40f, density))
    }

    @Test
    fun aTinyMarkIsNotAShape() {
        assertNull(InkShapes.arrow(draw(listOf(0f to 0f, 6f to 4f)), 12f, density))
        assertNull(InkShapes.shape(draw(listOf(0f to 0f, 6f to 4f)), 12f, density))
    }

    @Test
    fun everyColourReadsOnWhiteAndOnInk() {
        for (colour in InkColour.entries) {
            assertTrue("$colour", colour.contrast(0xFFFFFFFF.toInt()) >= 3.0)
            assertTrue("$colour", colour.contrast(0xFF0A0C10.toInt()) >= 3.0)
        }
    }

    private fun InkBoard<String>.shown(at: Long): Map<String, Float> = buildMap {
        draw(at) { value, left -> put(value, left) }
    }

    private fun InkBoard<String>.mark(value: String, from: Long, to: Long) {
        begin(from)
        add(value)
        lift(to)
    }

    @Test
    fun aWordFadesTogetherThreeSecondsAfterItsLastStroke() {
        val board = InkBoard<String>()
        board.mark("a", 0, 500)
        board.mark("b", 2_000, 2_500)
        assertEquals(mapOf("a" to 1f, "b" to 1f), board.shown(5_400))
        assertEquals(100L, board.nextChange(5_400))
        val fading = board.shown(5_700)
        assertTrue(fading.values.all { it in 0.1f..0.9f })
        assertEquals(fading["a"], fading["b"])
        assertTrue(board.shown(6_000).isEmpty())
        assertNull(board.nextChange(6_000))
        assertTrue(board.isEmpty)
    }

    @Test
    fun nothingFadesUnderTheFingerAndANewWordLetsTheOldOneGo() {
        val board = InkBoard<String>()
        board.mark("old", 0, 100)
        board.begin(2_900)
        assertEquals(1f, board.shown(9_000).getValue("old"), 0f)
        board.add("held")
        board.lift(9_000)
        board.begin(12_100)
        board.add("new")
        val shown = board.shown(12_200)
        assertTrue(shown.getValue("old") < 1f)
        assertEquals(1f, shown.getValue("new"), 0f)
    }

    @Test
    fun inkThatStaysIsThereUntilItIsClearedAndUndoBringsItBack() {
        val board = InkBoard<String>()
        board.setFades(false, 0)
        board.mark("a", 0, 100)
        board.mark("b", 200, 300)
        assertEquals(2, board.shown(60_000).size)
        board.clear(60_000)
        assertTrue(board.shown(60_000 + 300).isEmpty())
        assertTrue(board.undo())
        assertEquals(setOf("a", "b"), board.shown(60_400).keys)
        assertTrue(board.undo())
        assertEquals(setOf("a"), board.shown(60_400).keys)
        assertTrue(board.undo())
        assertFalse(board.canUndo)
        assertFalse(board.undo())
    }

    @Test
    fun switchingFadingOnGivesTheInkItsFullThreeSeconds() {
        val board = InkBoard<String>()
        board.setFades(false, 0)
        board.mark("a", 0, 100)
        board.setFades(true, 20_000)
        assertEquals(1f, board.shown(22_900).getValue("a"), 0f)
        assertTrue(board.shown(23_500).isEmpty())
    }

    @Test
    fun evenPointsKeepTheEnds() {
        val even = draw(straight(500f, 9f)).evenly(40)
        assertEquals(40, even.size)
        assertEquals(0f, even.x(0), 0f)
        assertTrue(abs(even.x(39) - 495f) < 1f)
    }
}
