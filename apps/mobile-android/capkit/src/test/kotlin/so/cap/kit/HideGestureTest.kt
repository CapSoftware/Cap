package so.cap.kit

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class HideGestureTest {
    private val box = HideBox(0.2, 0.4, 0.4, 0.1)

    @Test
    fun aMovedBoxKeepsItsSizeAndStopsAtTheEdges() {
        val moved = HideGrip.INSIDE.dragged(box, 0.9, -0.9)
        assertEquals(0.6, moved.x, 1e-9)
        assertEquals(0.0, moved.y, 1e-9)
        assertEquals(box.width, moved.width, 1e-9)
        assertEquals(box.height, moved.height, 1e-9)
    }

    @Test
    fun aBoxThatFollowedItsRowOffTheTopDoesNotJumpBackWhenTouched() {
        val above = HideBox(0.2, -0.04, 0.4, 0.1)
        assertEquals(above, HideGrip.INSIDE.dragged(above, 0.0, 0.0))
        assertEquals(above.y, HideGrip.INSIDE.dragged(above, 0.0, -0.3).y, 1e-9)
    }

    @Test
    fun aCornerMovesOnlyItsTwoSides() {
        val resized = HideGrip.TOP_LEFT.dragged(box, -0.1, 0.05)
        assertEquals(0.1, resized.x, 1e-9)
        assertEquals(0.45, resized.y, 1e-9)
        assertEquals(box.right, resized.right, 1e-9)
        assertEquals(box.bottom, resized.bottom, 1e-9)
    }

    @Test
    fun aCornerCannotBePulledThroughTheOppositeOne() {
        for (grip in HideGrip.entries - HideGrip.INSIDE) {
            for (far in listOf(-2.0, 2.0)) {
                val resized = grip.dragged(box, far, far)
                assertTrue("$grip $far $resized", resized.width >= Hiding.MIN_SIZE - 1e-9)
                assertTrue("$grip $far $resized", resized.height >= Hiding.MIN_SIZE - 1e-9)
                assertTrue("$grip $far $resized", HideBox(0.0, 0.0, 1.0, 1.0).covers(resized))
            }
        }
    }

    @Test
    fun aThinRowCanStillBeMovedByItsMiddle() {
        fun at(x: Double, y: Double) = HideGrip.at(x, y, 100.0, 500.0, 900.0, 540.0, 70.0)
        assertEquals(HideGrip.INSIDE, at(500.0, 520.0))
        assertEquals(HideGrip.INSIDE, at(500.0, 548.0))
        assertEquals(HideGrip.TOP_LEFT, at(100.0, 500.0))
        assertEquals(HideGrip.TOP_LEFT, at(60.0, 470.0))
        assertEquals(HideGrip.BOTTOM_RIGHT, at(930.0, 570.0))
        assertNull(at(500.0, 700.0))
        assertNull(at(980.0, 620.0))
    }

    @Test
    fun aSwipeAlongALineOfTextTakesTheWholeLine() {
        val line = HideBox(0.1, 0.3, 0.6, 0.03)
        val swiped = HideSnapping.swiped(HideBox(0.15, 0.31, 0.4, 0.004), listOf(line), 0.025)
        assertEquals(HideBox(0.15, 0.3, 0.4, 0.03), swiped)
        val nowhere = HideSnapping.swiped(HideBox(0.15, 0.6, 0.4, 0.004), listOf(line), 0.025)
        assertEquals(0.025, nowhere.height, 1e-9)
        assertEquals(0.602, nowhere.y + nowhere.height / 2, 1e-9)
        val meant = HideBox(0.15, 0.2, 0.4, 0.3)
        assertEquals(meant, HideSnapping.swiped(meant, listOf(line), 0.025))
    }

    @Test
    fun aSolidCoverTakesTheColourOfThePaperNotTheInk() {
        val width = 100
        val paper = 0xFFF2F4F8.toInt()
        val ink = 0xFF111111.toInt()
        val pixels =
            IntArray(width * 60) { index ->
                val x = index % width
                val y = index / width
                if (y in 24..36 && x in 20..80 && x % 4 == 0) ink
                else if (y < 10) 0xFF2060D0.toInt() else paper
            }
        val colour = HideColor.around(pixels, width, 60, HideBox(0.2, 0.4, 0.6, 0.2))
        assertEquals(Rgb(0xF2, 0xF4, 0xF8), colour)
    }

    @Test
    fun aBoxInTheCornerStillFindsAColour() {
        val pixels = IntArray(40 * 40) { 0xFF336699.toInt() }
        val expected = Rgb(0x33, 0x66, 0x99)
        assertEquals(expected, HideColor.around(pixels, 40, 40, HideBox(0.98, 0.98, 0.02, 0.02)))
        assertEquals(expected, HideColor.around(pixels, 40, 40, HideBox(-0.2, -0.2, 0.1, 0.1)))
    }

    @Test
    fun startingEarlierKeepsWhatWasThereAndNeedsNoSecondLook() {
        val area =
            HiddenArea(
                "a",
                4.0,
                9.0,
                listOf(HideKey(4.0, box, placed = true)),
                followed = EditRange(4.0, 9.0),
            )
        val before = box.copy(y = 0.8)
        val found = HideEarlier(2.0, listOf(HideKey(2.0, before), HideKey(4.0, box)))
        val next = area.startingEarlier(found)
        assertEquals(2.0, next.start, 1e-9)
        assertEquals(before, next.boxAt(2.0))
        assertEquals(box, next.boxAt(6.0))
        assertEquals(2, next.keys.size)
        assertFalse(next.needsFollowing)
    }

    @Test
    fun anAreaDrawnOverAnOldFrameCoversThatFrame() {
        val area = HiddenArea("a", 3.0, 9.0, listOf(HideKey(3.0, box, placed = true)))
        assertNull(area.coverOver(2.0, 2.0))
        val whole = listOf(area).onWholeFrames { if (it >= 2.0) 2.0 else 0.0 }.single()
        assertTrue(whole.coverOver(2.0, 2.0)!!.covers(box))
        assertNull(whole.coverOver(0.0, 0.0))
    }

    @Test
    fun aFrameStoredSidewaysIsStoodUpright() {
        val stored = LumaFrame(0.0, 3, 2, byteArrayOf(1, 2, 3, 4, 5, 6))
        val right = stored.turned(90)
        assertEquals(2 to 3, right.width to right.height)
        assertEquals(listOf<Byte>(4, 1, 5, 2, 6, 3), right.luma.toList())
        assertEquals(listOf<Byte>(6, 5, 4, 3, 2, 1), stored.turned(180).luma.toList())
        assertEquals(listOf<Byte>(3, 6, 2, 5, 1, 4), stored.turned(270).luma.toList())
        assertEquals(stored.luma.toList(), right.turned(270).luma.toList())
    }
}
