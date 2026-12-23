package so.cap.kit

import kotlin.math.abs
import kotlin.math.cos
import kotlin.math.hypot
import kotlin.math.sin
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class ScreenshotMarksTest {
    private fun at(x: Double, y: Double) = AnnotationPoint(x, y)

    private fun mark(type: AnnotationType, x: Double, y: Double, width: Double, height: Double) =
        Annotation("m", type, x, y, width, height)

    @Test
    fun anArrowIsWidestAtItsHeadAndEndsExactlyAtItsTip() {
        val outline = Arrows.outline(at(0.0, 0.0), at(400.0, 0.0), null, 20.0)

        assertEquals(400.0 - 20.0 * Arrows.EDGE / 2, outline.maxOf { it.x }, 0.001)
        fun thickness(x: Double): Double {
            val near = outline.filter { abs(it.x - x) < 9 }
            return near.maxOf { it.y } - near.minOf { it.y }
        }
        assertTrue(thickness(20.0) < thickness(180.0))
        assertTrue(thickness(180.0) < thickness(320.0) * 0.6)
        assertEquals(outline.maxOf { it.y }, -outline.minOf { it.y }, 0.001)
    }

    @Test
    fun aShortArrowShrinksItsHeadInsteadOfTurningInsideOut() {
        val outline = Arrows.outline(at(0.0, 0.0), at(30.0, 0.0), null, 24.0)

        assertTrue(outline.minOf { it.x } >= -1.0)
        assertTrue(outline.maxOf { it.y } < 12.0)
    }

    @Test
    fun aBentArrowPassesThroughTheHandleThatBentIt() {
        val arrow = mark(AnnotationType.ARROW, 0.0, 0.0, 200.0, 0.0).copy(bend = at(100.0, 60.0))

        assertTrue(arrow.touches(at(100.0, 60.0), 0.5))
        assertFalse(arrow.touches(at(100.0, 0.0), 5.0))
        assertEquals(at(110.0, 65.0), arrow.moved(10.0, 5.0).middle)
        assertNull(Curves.straightened(at(0.0, 0.0), at(200.0, 0.0), at(100.0, 3.0), 4.0))
        assertNotNull(Curves.straightened(at(0.0, 0.0), at(200.0, 0.0), at(100.0, 9.0), 4.0))
    }

    @Test
    fun aBoxIsPickedUpByItsLineAndNotByTheEmptySpaceInside() {
        val box = mark(AnnotationType.RECTANGLE, 100.0, 100.0, 200.0, 200.0)

        assertTrue(box.touches(at(100.0, 180.0), 4.0))
        assertFalse(box.touches(at(200.0, 200.0), 4.0))
        assertTrue(box.covers(at(200.0, 200.0), 4.0))
    }

    @Test
    fun resizingATurnedBoxKeepsTheOppositeCornerWhereItWas() {
        val box = mark(AnnotationType.RECTANGLE, 100.0, 100.0, 200.0, 100.0).copy(rotation = 30.0)
        val fixed = box.handle(BoxHandle(-1, -1))

        val resized = box.resized(BoxHandle(1, 1), at(420.0, 340.0), 10.0)

        assertEquals(fixed.x, resized.handle(BoxHandle(-1, -1)).x, 1e-6)
        assertEquals(fixed.y, resized.handle(BoxHandle(-1, -1)).y, 1e-6)
        assertEquals(420.0, resized.handle(BoxHandle(1, 1)).x, 1e-6)
        assertEquals(340.0, resized.handle(BoxHandle(1, 1)).y, 1e-6)
    }

    @Test
    fun aStepStaysRoundAndNothingShrinksToNothing() {
        val step = mark(AnnotationType.STEP, 100.0, 100.0, 60.0, 60.0)

        val resized = step.resized(BoxHandle(1, 1), at(260.0, 180.0), 20.0)
        assertEquals(resized.width, resized.height, 0.0)
        assertEquals(100.0, resized.x, 1e-6)

        val box = mark(AnnotationType.RECTANGLE, 0.0, 0.0, 100.0, 100.0)
        assertEquals(12.0, box.resized(BoxHandle(1, 0), at(-90.0, 0.0), 12.0).width, 1e-6)
    }

    @Test
    fun aRoundMarkIsPulledByItsEdgeAndFollowsTheFinger() {
        val glass = mark(AnnotationType.MAGNIFIER, 100.0, 100.0, 200.0, 200.0)
        val grip = glass.handle(BoxHandle(1, 1))
        assertEquals(100.0, hypot(grip.x - 200.0, grip.y - 200.0), 1e-6)

        assertEquals(200.0, glass.resized(BoxHandle(1, 1), grip, 20.0).width, 1e-6)

        val grown = glass.resized(BoxHandle(1, 1), at(400.0, 400.0), 20.0)
        assertEquals(400.0, grown.handle(BoxHandle(1, 1)).x, 1e-6)
        assertEquals(400.0, grown.handle(BoxHandle(1, 1)).y, 1e-6)
        assertEquals(100.0, grown.x, 1e-6)
        assertEquals(100.0, grown.y, 1e-6)
    }

    @Test
    fun pinchingTextGrowsItsLettersAndTwistingSettlesUpright() {
        val label = mark(AnnotationType.TEXT, 100.0, 100.0, 200.0, 50.0)

        val grown = label.transformed(label.centre, 2.0, 0.0, 4.0)
        assertEquals(label.strokeWidth * 2, grown.strokeWidth, 1e-6)
        assertEquals(400.0, grown.width, 1e-6)
        assertEquals(label.centre, grown.centre)
        assertEquals(0.0, label.transformed(label.centre, 1.0, 3.0, 4.0).rotation, 1e-6)
        assertEquals(20.0, label.transformed(label.centre, 1.0, 20.0, 4.0).rotation, 1e-6)
    }

    @Test
    fun anArrowNearlyLevelIsMadeLevel() {
        assertEquals(0.0, straightened(at(0.0, 0.0), at(200.0, 8.0)).y, 1e-6)
        assertEquals(at(200.0, 60.0), straightened(at(0.0, 0.0), at(200.0, 60.0)))
    }

    @Test
    fun aShakyLineIsSmoothedAndKeepsItsEnds() {
        val shaky = (0..200).map { at(it * 3.0, if (it % 2 == 0) 0.0 else 3.0) }

        val smooth = Pen.smoothed(shaky, 2.7)

        assertEquals(shaky.first(), smooth.first())
        assertEquals(shaky.last(), smooth.last())
        assertTrue("${smooth.size}", smooth.size < 40)
        assertTrue(smooth.drop(1).dropLast(1).all { it.y in 0.9..2.1 })
    }

    private fun drawing(points: List<AnnotationPoint>) =
        mark(AnnotationType.DRAW, 0.0, 0.0, 0.0, 0.0).copy(points = points)

    @Test
    fun nearlyPerfectShapesAreTidiedAndHandwritingIsLeftAlone() {
        val circle =
            (0..60).map {
                val angle = it * Math.PI * 2 / 60
                val wobble = 1 + 0.03 * sin(angle * 5)
                at(400 + 150 * wobble * cos(angle), 400 + 144 * wobble * sin(angle))
            }
        val tidy = checkNotNull(Pen.tidied(drawing(circle), 2.7))
        assertEquals(AnnotationType.CIRCLE, tidy.type)
        assertEquals(tidy.width, tidy.height, 0.0)

        val corners = listOf(0.0 to 0.0, 300.0 to 6.0, 296.0 to 180.0, 4.0 to 176.0, 2.0 to 8.0)
        val box =
            corners.zipWithNext().flatMap { (from, to) ->
                (0..20).map {
                    at(
                        from.first + (to.first - from.first) * it / 20,
                        from.second + (to.second - from.second) * it / 20,
                    )
                }
            }
        assertEquals(AnnotationType.RECTANGLE, Pen.tidied(drawing(box), 2.7)?.type)

        val line = (0..40).map { at(it * 10.0, it * 0.3 + sin(it.toDouble())) }
        assertEquals(AnnotationType.LINE, Pen.tidied(drawing(line), 2.7)?.type)
        assertEquals(0.0, checkNotNull(Pen.tidied(drawing(line), 2.7)).height, 1e-6)

        val wave = (0..80).map { at(it * 5.0, 60 * sin(it / 6.0)) }
        assertNull(Pen.tidied(drawing(wave), 2.7))
        val loop =
            (0..80).map {
                val angle = it * Math.PI * 4 / 80
                at(200 + 80 * cos(angle), 200 + 80 * sin(angle))
            }
        assertNull(Pen.tidied(drawing(loop), 2.7))
        val dash = (0..10).map { at(it * 4.0, 0.0) }
        assertNull(Pen.tidied(drawing(dash), 2.7))
    }

    @Test
    fun aBoxSnapsToTheClosestLineOnEachAxis() {
        val lines = SnapLines.of(listOf(ScreenshotRect(100.0, 100.0, 200.0, 50.0)))

        val snap = lines.near(ScreenshotRect(104.0, 300.0, 80.0, 40.0), 6.0)
        assertEquals(-4.0, snap.dx, 0.0)
        assertEquals(100.0, checkNotNull(snap.x), 0.0)
        assertNull(snap.y)
        assertEquals(
            at(300.0, 151.0),
            lines.near(at(297.0, 151.0), 5.0).let {
                at(it.apply(at(297.0, 151.0)).x, 151.0)
            },
        )
        assertEquals(Snap.NONE, lines.near(at(500.0, 500.0), 5.0))
    }

    @Test
    fun aCropWithAShapeKeepsItAndStaysInThePicture() {
        val picture = ScreenshotRect(0.0, 0.0, 1000.0, 2000.0)
        val crop = ScreenshotRect(100.0, 100.0, 400.0, 400.0)

        val grown = crop.recropped(BoxHandle(1, 1), at(5000.0, 300.0), 1.0, picture, 32.0)
        assertEquals(ScreenshotRect(100.0, 100.0, 900.0, 900.0), grown)
        val side = crop.recropped(BoxHandle(1, 0), at(700.0, 0.0), 1.0, picture, 32.0)
        assertEquals(ScreenshotRect(100.0, 0.0, 600.0, 600.0), side)
        val free = crop.recropped(BoxHandle(-1, 0), at(-50.0, 0.0), null, picture, 32.0)
        assertEquals(ScreenshotRect(0.0, 100.0, 500.0, 400.0), free)
        assertEquals(ScreenshotRect(0.0, 500.0, 1000.0, 1000.0), picture.fitted(1.0))
        assertEquals(crop.copy(x = 600.0), crop.shifted(9000.0, 0.0, picture))
    }

    @Test
    fun undoingSaysWhatWasUndoneAndRedoingPutsItBack() {
        val history = NamedHistory<Int, String>(1).applying(2, "two").applying(3, "three")

        val back = checkNotNull(history.undone())
        assertEquals("three", history.undoName)
        assertEquals("three", back.redoName)
        assertEquals("two", back.undoName)
        assertEquals(3, back.redone()?.current)
        assertEquals("three", back.redone()?.undoName)
        assertNull(back.applying(4, "four").redone())
        assertNull(NamedHistory<Int, String>(1).undone())
    }
}
